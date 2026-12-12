//! The privacy guarantees of the processor, the model check and the real model.

use super::*;

const W: usize = 160;
const H: usize = 90;

/// The "room": vertical stripes of saturated colours, easy to recognise in any output.
fn room() -> Yuv {
    let mut rgb = Rgb::new(W, H);
    for y in 0..H {
        for x in 0..W {
            let c = if (x / 4) % 2 == 0 { [255, 255, 0] } else { [0, 0, 255] };
            rgb.data[(y * W + x) * 3..(y * W + x) * 3 + 3].copy_from_slice(&c);
        }
    }
    Yuv::from_rgb(&rgb)
}

struct NoPerson;
impl Infer for NoPerson {
    fn infer(&self, _: &[f32], out: &mut [f32]) -> Result<(), String> {
        out.fill(0.01);
        Ok(())
    }
}

struct Broken;
impl Infer for Broken {
    fn infer(&self, _: &[f32], _: &mut [f32]) -> Result<(), String> {
        Err("model".into())
    }
}

/// A loader that waits until the test opens the gate.
fn gated(model: Arc<dyn Infer>) -> (BackgroundOptions, mpsc::Sender<()>) {
    let (open, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let options = BackgroundOptions {
        loader: Arc::new(move || {
            let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(20));
            Ok(model.clone())
        }),
        model_delay: Duration::ZERO,
    };
    (options, open)
}

fn instant(model: Arc<dyn Infer>) -> BackgroundOptions {
    BackgroundOptions { loader: Arc::new(move || Ok(model.clone())), model_delay: Duration::ZERO }
}

fn is_placeholder(yuv: &Yuv) -> bool {
    *yuv == Yuv::filled(yuv.width, yuv.height, PLACEHOLDER)
}

fn is_colour(yuv: &Yuv, colour: [u8; 3]) -> bool {
    *yuv == Yuv::filled(yuv.width, yuv.height, colour)
}

/// Spread of the luma along the middle row: high for the stripes, low once blurred.
fn stripe_contrast(yuv: &Yuv) -> u8 {
    let row = &yuv.y[(yuv.height / 2) * yuv.width..(yuv.height / 2 + 1) * yuv.width];
    let inner = &row[20..yuv.width - 20];
    inner.iter().max().unwrap() - inner.iter().min().unwrap()
}

/// Feeds frames until `want` accepts an output or the time is up; checks every output.
fn pump(processor: &mut BackgroundProcessor, mut check: impl FnMut(&Output), mut want: impl FnMut(&Output) -> bool) -> bool {
    let frame = room();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let output = processor.step(W, H, || frame.clone());
        check(&output);
        if want(&output) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn choices_parse_and_print() {
    assert_eq!(BackgroundChoice::parse("none").unwrap(), BackgroundChoice::None);
    assert_eq!(BackgroundChoice::parse("blur").unwrap(), BackgroundChoice::Blur);
    assert_eq!(BackgroundChoice::parse("color:#D9E4D9").unwrap(), BackgroundChoice::Color([0xd9, 0xe4, 0xd9]));
    assert_eq!(BackgroundChoice::parse("#263e47").unwrap(), BackgroundChoice::Color([0x26, 0x3e, 0x47]));
    assert_eq!(BackgroundChoice::parse("image:C:\\Bilder\\a b.png").unwrap(), BackgroundChoice::Image("C:\\Bilder\\a b.png".into()));
    assert!(BackgroundChoice::parse("image:").is_err());
    assert!(BackgroundChoice::parse("#12345").is_err());
    assert!(BackgroundChoice::parse("rot").is_err());
    for choice in [BackgroundChoice::None, BackgroundChoice::Blur, BackgroundChoice::Color([1, 2, 254]), BackgroundChoice::Image("x.png".into())] {
        assert_eq!(BackgroundChoice::parse(&choice.spec()).unwrap(), choice);
    }
    // The web app's default for a new camera is replacement with "Salbei".
    assert_eq!(BackgroundChoice::default(), BackgroundChoice::Color([0xd9, 0xe4, 0xd9]));
}

#[test]
fn the_embedded_model_matches_the_pinned_hash() {
    model::verify(model::MODEL_BYTES, model::MANIFEST).unwrap();
    assert_eq!(model::sha256_hex(model::MODEL_BYTES), "3241ac4ad8aa35bdaf33946776db29f7c283a413aa0b0dacb9483594b4531aad");
    let mut tampered = model::MODEL_BYTES.to_vec();
    tampered[1000] ^= 1;
    assert_eq!(model::verify(&tampered, model::MANIFEST).unwrap_err(), "model-checksum");
    assert!(model::Model::load_from(&tampered, model::MANIFEST).is_err());
    let other = model::MANIFEST.replace("3241ac4a", "0241ac4a");
    assert_eq!(model::verify(model::MODEL_BYTES, &other).unwrap_err(), "model-checksum");
}

#[test]
fn nothing_but_the_placeholder_before_the_model_is_ready() {
    let (options, open) = gated(Arc::new(NoPerson));
    let background = Background::with_options(BackgroundChoice::Color([200, 40, 40]), options);
    let mut processor = BackgroundProcessor::new(background.clone());
    let frame = room();
    for _ in 0..50 {
        match processor.step(W, H, || frame.clone()) {
            Output::Picture(p) => assert!(is_placeholder(&p)),
            other => panic!("before the model: {other:?}"),
        }
    }
    assert_eq!(background.status().state, BackgroundState::Loading);
    assert_eq!(background.status().message, TEXT_LOADING);
    assert_eq!(background.stats.model_ready_ms.load(Ordering::Relaxed), 0);
    open.send(()).unwrap();
    let composed = pump(
        &mut processor,
        |o| assert_ne!(*o, Output::Raw),
        |o| matches!(o, Output::Picture(p) if !is_placeholder(p)),
    );
    assert!(composed);
    assert!(background.stats.model_ready_ms.load(Ordering::Relaxed) > 0);
    assert!(background.stats.first_composed_ms.load(Ordering::Relaxed) >= background.stats.model_ready_ms.load(Ordering::Relaxed));
    assert_eq!(background.stats.raw_frames.load(Ordering::Relaxed), 0);
    assert_eq!(background.status().message, TEXT_REPLACED);
}

#[test]
fn switching_never_lets_a_raw_or_stale_frame_through() {
    let background = Background::with_options(BackgroundChoice::Color([200, 40, 40]), instant(Arc::new(NoPerson)));
    let mut processor = BackgroundProcessor::new(background.clone());
    let picture = Rgb::filled(64, 64, [10, 200, 30]);
    let raw = room();
    // Each step: the choice, the frames composed for it must look like `expect`.
    let steps: Vec<(BackgroundChoice, Box<dyn Fn(&Yuv) -> bool>)> = vec![
        (BackgroundChoice::Color([200, 40, 40]), Box::new(|p| is_colour(p, [200, 40, 40]))),
        (BackgroundChoice::Image("bild.png".into()), Box::new(|p| is_colour(p, [10, 200, 30]))),
        (BackgroundChoice::Blur, Box::new(|p| stripe_contrast(p) < 30)),
        (BackgroundChoice::None, Box::new(|_| false)),
        (BackgroundChoice::Blur, Box::new(|p| stripe_contrast(p) < 30)),
        (BackgroundChoice::Image("bild.png".into()), Box::new(|p| is_colour(p, [10, 200, 30]))),
        (BackgroundChoice::Color([0x26, 0x3e, 0x47]), Box::new(|p| is_colour(p, [0x26, 0x3e, 0x47]))),
    ];
    assert!(stripe_contrast(&raw) > 100);
    for (choice, expect) in &steps {
        match choice {
            BackgroundChoice::Image(path) => background.set_image(path, picture.clone()),
            other => background.set_choice(other.clone()),
        }
        assert_eq!(background.choice(), *choice);
        if *choice == BackgroundChoice::None {
            // Only the explicit choice passes the camera through, from the next frame on.
            assert_eq!(processor.step(W, H, || raw.clone()), Output::Raw);
            continue;
        }
        let composed = std::cell::Cell::new(0);
        let frames = std::cell::Cell::new(0);
        let done = pump(
            &mut processor,
            |o| {
                frames.set(frames.get() + 1);
                match o {
                    Output::Raw => panic!("raw frame after switching to {choice:?}"),
                    Output::Picture(p) => {
                        assert!(*p != raw, "raw content after switching to {choice:?}");
                        assert!(is_placeholder(p) || expect(p), "stale or wrong frame after switching to {choice:?}");
                        if !is_placeholder(p) {
                            composed.set(composed.get() + 1);
                        }
                    }
                    Output::Drop => {}
                }
            },
            |_| composed.get() >= 3,
        );
        assert!(done, "{choice:?}: {} composed of {}", composed.get(), frames.get());
    }
    assert_eq!(background.stats.raw_frames.load(Ordering::Relaxed), 1);
}

#[test]
fn a_model_that_cannot_load_keeps_the_camera_hidden() {
    let options = BackgroundOptions { loader: Arc::new(|| Err("model-checksum".into())), model_delay: Duration::ZERO };
    let background = Background::with_options(BackgroundChoice::Blur, options);
    let mut processor = BackgroundProcessor::new(background.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    while background.status().state != BackgroundState::Error && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(background.status().message, TEXT_FAILED);
    for _ in 0..20 {
        match processor.step(W, H, room) {
            Output::Picture(p) => assert!(is_placeholder(&p)),
            other => panic!("{other:?}"),
        }
    }
    // "Nicht ersetzen" is the way out, and it is explicit.
    background.set_choice(BackgroundChoice::None);
    assert_eq!(processor.step(W, H, room), Output::Raw);
    assert_eq!(background.status().state, BackgroundState::Off);
}

#[test]
fn a_failing_frame_stops_with_the_placeholder() {
    let background = Background::with_options(BackgroundChoice::Color([1, 2, 3]), instant(Arc::new(Broken)));
    let mut processor = BackgroundProcessor::new(background.clone());
    let stopped = pump(&mut processor, |o| assert!(matches!(o, Output::Picture(p) if is_placeholder(p))), |_| {
        background.status().state == BackgroundState::Error
    });
    assert!(stopped);
    assert_eq!(background.status().message, TEXT_STOPPED);
    for _ in 0..10 {
        assert!(matches!(processor.step(W, H, room), Output::Picture(p) if is_placeholder(&p)));
    }
}

#[test]
fn a_picture_that_cannot_be_loaded_keeps_the_previous_choice() {
    let background = Background::with_options(BackgroundChoice::Blur, instant(Arc::new(NoPerson)));
    let dir = std::env::temp_dir().join(format!("vidconfer-bg-choice-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("kaputt.png");
    std::fs::write(&path, b"no picture").unwrap();
    background.set_choice(BackgroundChoice::Image(path));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut notice = None;
    while notice.is_none() && Instant::now() < deadline {
        notice = background.take_notice();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(notice.as_deref(), Some(picture::IMAGE_LIMIT_TEXT));
    assert_eq!(background.choice(), BackgroundChoice::Blur);
    // A real picture becomes the choice once loaded.
    let good = dir.join("gut.png");
    image::RgbImage::from_pixel(40, 30, image::Rgb([5, 6, 7])).save(&good).unwrap();
    background.set_choice(BackgroundChoice::Image(good.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while background.choice() != BackgroundChoice::Image(good.clone()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(background.choice(), BackgroundChoice::Image(good));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The real model on the public-domain astronaut picture the browser tests use: the person
/// is kept, the surroundings are replaced. Also prints the inference time.
#[test]
fn the_real_model_keeps_the_astronaut() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../tests/fixtures/astronaut.png");
    let astronaut = picture::load_image(&path).expect("tests/fixtures/astronaut.png");
    // Into a 16:9 frame like the camera: the 512 × 512 picture centred on grey.
    let (w, h) = (960, 540);
    let mut frame = Rgb::filled(w, h, [128, 128, 128]);
    let scaled = picture::resample(&astronaut, 0.0, 0.0, 512.0, 512.0, 540, 540);
    for y in 0..540 {
        let o = (y * w + 210) * 3;
        frame.data[o..o + 540 * 3].copy_from_slice(&scaled.data[y * 540 * 3..(y + 1) * 540 * 3]);
    }
    let started = Instant::now();
    let model = model::Model::load().unwrap();
    let load_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut compositor = compositor::Compositor::default();
    let mut segmenter = |v: &[f32], o: &mut [f32]| model.infer(v, o);
    let mut times = Vec::new();
    let mut alpha = Vec::new();
    for i in 0..6 {
        let started = Instant::now();
        alpha = compositor.matte(&frame, 0, i as f64 * 66.0, &mut segmenter).unwrap();
        times.push((started.elapsed().as_secs_f64() * 1000.0, compositor.inference_ms));
    }
    // The astronaut's face (about x 0.45, y 0.3 of the picture) and suit are kept; the grey
    // margins left and right are background.
    let at = |fx: f64, fy: f64| alpha[(fy * 540.0) as usize * w + 210 + (fx * 540.0) as usize];
    assert!(at(0.45, 0.3) > 200, "face {}", at(0.45, 0.3));
    assert!(at(0.45, 0.8) > 200, "suit {}", at(0.45, 0.8));
    assert_eq!(alpha[270 * w + 40], 0);
    assert_eq!(alpha[270 * w + 920], 0);
    let kept = alpha.iter().filter(|&&a| a > 127).count() as f64 / (w * h) as f64;
    assert!(kept > 0.1 && kept < 0.55, "{kept}");
    eprintln!("model load {load_ms:.1} ms; per frame (total ms, model ms): {times:.1?}");
}
