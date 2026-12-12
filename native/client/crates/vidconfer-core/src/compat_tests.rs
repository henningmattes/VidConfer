//! Checks the scalar STL fallbacks in compat/msvc_stl_compat.cpp against the semantics of
//! the standard algorithms they replace (libwebrtc's SDP parser depends on `search`).

#![cfg(all(test, target_env = "msvc"))]

use std::ffi::c_void;

#[repr(C)]
struct MinMax {
    min: *const c_void,
    max: *const c_void,
}

unsafe extern "system" {
    fn vidconfer_compat__std_search_1(f1: *const c_void, l1: *const c_void, f2: *const c_void, n2: usize) -> *const c_void;
    fn vidconfer_compat__std_find_end_1(f1: *const c_void, l1: *const c_void, f2: *const c_void, n2: usize) -> *const c_void;
    fn vidconfer_compat__std_find_end_2(f1: *const c_void, l1: *const c_void, f2: *const c_void, n2: usize) -> *const c_void;
    fn vidconfer_compat__std_find_first_of_trivial_pos_1(h: *const c_void, hn: usize, n: *const c_void, nn: usize) -> usize;
    fn vidconfer_compat__std_bitset_to_string_1(dest: *mut u8, src: *const c_void, bits: usize, e0: u8, e1: u8);
    fn vidconfer_compat__std_remove_2(f: *mut c_void, l: *mut c_void, v: u16) -> *mut c_void;
    fn vidconfer_compat__std_remove_8(f: *mut c_void, l: *mut c_void, v: u64) -> *mut c_void;
    fn vidconfer_compat__std_max_8i(f: *const c_void, l: *const c_void) -> i64;
    fn vidconfer_compat__std_max_8u(f: *const c_void, l: *const c_void) -> u64;
    fn vidconfer_compat__std_min_8u(f: *const c_void, l: *const c_void) -> u64;
    fn vidconfer_compat__std_min_element_f(f: *const c_void, l: *const c_void, unused: bool) -> *const c_void;
    fn vidconfer_compat__std_max_element_f(f: *const c_void, l: *const c_void, unused: bool) -> *const c_void;
    fn vidconfer_compat__std_minmax_element_f(f: *const c_void, l: *const c_void, unused: bool) -> MinMax;
}

fn range<T>(s: &[T]) -> (*const c_void, *const c_void) {
    let r = s.as_ptr_range();
    (r.start as *const c_void, r.end as *const c_void)
}

fn offset<T>(s: &[T], p: *const c_void) -> usize {
    (p as usize - s.as_ptr() as usize) / std::mem::size_of::<T>()
}

#[test]
fn search_and_find_end_match_std_semantics() {
    let hay = b"a=ice-ufrag:abc a=ice-ufrag:abd";
    let (f, l) = range(hay);
    unsafe {
        let find = |needle: &[u8]| offset(hay, vidconfer_compat__std_search_1(f, l, needle.as_ptr().cast(), needle.len()));
        assert_eq!(find(b"ufrag:"), 6);
        assert_eq!(find(b"abd"), 28);
        assert_eq!(find(b"xyz"), hay.len());
        assert_eq!(find(b""), 0);
        let last = |needle: &[u8]| offset(hay, vidconfer_compat__std_find_end_1(f, l, needle.as_ptr().cast(), needle.len()));
        assert_eq!(last(b"ufrag:"), 22);
        assert_eq!(last(b"a="), 16);
        assert_eq!(last(b"xyz"), hay.len());
        assert_eq!(last(b""), hay.len());
        assert_eq!(last(hay), 0);
        let wide: Vec<u16> = "x/y/z".encode_utf16().collect();
        let slash: Vec<u16> = "/".encode_utf16().collect();
        let (wf, wl) = range(&wide);
        assert_eq!(offset(&wide, vidconfer_compat__std_find_end_2(wf, wl, slash.as_ptr().cast(), 1)), 3);
    }
}

#[test]
fn find_first_of_and_bitset() {
    let hay = b"key=value; other";
    unsafe {
        assert_eq!(vidconfer_compat__std_find_first_of_trivial_pos_1(hay.as_ptr().cast(), hay.len(), b";= ".as_ptr().cast(), 3), 3);
        assert_eq!(vidconfer_compat__std_find_first_of_trivial_pos_1(hay.as_ptr().cast(), hay.len(), b"#".as_ptr().cast(), 1), usize::MAX);
        let words: [u64; 1] = [0b1011 | (1 << 39)];
        let mut out = [0u8; 40];
        vidconfer_compat__std_bitset_to_string_1(out.as_mut_ptr(), words.as_ptr().cast(), 40, b'0', b'1');
        let text = std::str::from_utf8(&out).unwrap();
        assert!(text.starts_with('1') && text.ends_with("1011"));
        assert_eq!(text.matches('1').count(), 4);
    }
}

#[test]
fn remove_and_min_max() {
    unsafe {
        let mut v8: Vec<u64> = vec![1, 7, 2, 7, 7, 3];
        let r = v8.as_mut_ptr_range();
        let end = vidconfer_compat__std_remove_8(r.start.cast(), r.end.cast(), 7);
        assert_eq!(&v8[..offset(&v8, end)], &[1, 2, 3]);
        let mut v2: Vec<u16> = vec![5, 0, 5];
        let r = v2.as_mut_ptr_range();
        let end = vidconfer_compat__std_remove_2(r.start.cast(), r.end.cast(), 5);
        assert_eq!(&v2[..offset(&v2, end)], &[0]);
        let signed: [i64; 4] = [-5, 3, -9, 2];
        let (f, l) = range(&signed);
        assert_eq!(vidconfer_compat__std_max_8i(f, l), 3);
        let unsigned: [u64; 3] = [7, u64::MAX, 1];
        let (f, l) = range(&unsigned);
        assert_eq!(vidconfer_compat__std_max_8u(f, l), u64::MAX);
        assert_eq!(vidconfer_compat__std_min_8u(f, l), 1);
        let floats: [f32; 10] = [3.0, 1.0, 4.0, 1.0, 5.0, 9.0, 2.0, 6.0, 5.0, 9.0];
        let (f, l) = range(&floats);
        assert_eq!(offset(&floats, vidconfer_compat__std_min_element_f(f, l, false)), 1);
        assert_eq!(offset(&floats, vidconfer_compat__std_max_element_f(f, l, false)), 5);
        let both = vidconfer_compat__std_minmax_element_f(f, l, false);
        assert_eq!((offset(&floats, both.min), offset(&floats, both.max)), (1, 9));
    }
}
