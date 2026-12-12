use libwebrtc::peer_connection_factory::{PeerConnectionFactory, RtcConfiguration};
use libwebrtc::rtp_sender::VideoEncoderBackend;

fn main() {
    let factory = PeerConnectionFactory::default();
    println!("codecs: {:?}", factory.video_encoder_codecs(VideoEncoderBackend::Software));
    let pc = factory.create_peer_connection(RtcConfiguration::default()).unwrap();
    println!("pc: {pc:?}");
}
