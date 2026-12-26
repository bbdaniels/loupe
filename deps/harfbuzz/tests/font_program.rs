//! A font that carries a program: prefix-bars.ttf holds a `Wasm` table whose
//! `shape` function maps each digit to bar<running sum of digits mod 10> with
//! advance 100 * (digit + 1). With the font-programs feature HarfBuzz must run
//! it; without the feature, or with the program removed, the font's cmap
//! applies (digit d to glyph id 2 + d, advance 600).

use harfbuzz::*;
use std::ptr;

const WITH_PROGRAM: &[u8] = include_bytes!("font-program/prefix-bars.ttf");
const PLAIN: &[u8] = include_bytes!("font-program/prefix-bars-plain.ttf");
const TEXT: &str = "3729 15";

/// (glyph id, cluster, x advance) per output glyph.
type Shaped = Vec<(u32, u32, i32)>;

unsafe fn run(font: *mut hb_font_t, shapers: Option<&[&[u8]]>) -> Shaped {
    let buf = hb_buffer_create();
    hb_buffer_add_utf8(buf, TEXT.as_ptr() as _, TEXT.len() as i32, 0, TEXT.len() as i32);
    hb_buffer_guess_segment_properties(buf);
    match shapers {
        None => hb_shape(font, buf, ptr::null(), 0),
        Some(list) => {
            let mut ptrs: Vec<*const i8> = list.iter().map(|s| s.as_ptr() as _).collect();
            ptrs.push(ptr::null());
            assert_ne!(hb_shape_full(font, buf, ptr::null(), 0, ptrs.as_ptr()), 0);
        }
    }
    let mut n = 0;
    let infos = hb_buffer_get_glyph_infos(buf, &mut n);
    let pos = hb_buffer_get_glyph_positions(buf, &mut n);
    let out = (0..n as usize)
        .map(|i| {
            let (g, p) = (&*infos.add(i), &*pos.add(i));
            (g.codepoint, g.cluster, p.x_advance)
        })
        .collect();
    hb_buffer_destroy(buf);
    out
}

/// A font built from memory with hb_face_create, scale left at upem (1000).
unsafe fn blob_font(data: &'static [u8]) -> *mut hb_font_t {
    let blob = hb_blob_create(
        data.as_ptr() as _,
        data.len() as u32,
        hb_memory_mode_t::HB_MEMORY_MODE_READONLY,
        ptr::null_mut(),
        None,
    );
    let face = hb_face_create(blob, 0);
    let font = hb_font_create(face);
    hb_font_set_scale(font, 1000, 1000);
    hb_face_destroy(face);
    hb_blob_destroy(blob);
    font
}

/// The route wezterm-font takes (hbwrap::Font::new): a FreeType face handed
/// to hb_ft_font_create_referenced, here at 1000 pixels per em so that 26.6
/// advances are 64 times font units.
unsafe fn freetype_font(data: &'static [u8]) -> *mut hb_font_t {
    let mut lib: freetype::FT_Library = ptr::null_mut();
    assert_eq!(freetype::FT_Init_FreeType(&mut lib), 0);
    let mut face: freetype::FT_Face = ptr::null_mut();
    assert_eq!(
        freetype::FT_New_Memory_Face(lib, data.as_ptr(), data.len() as _, 0, &mut face),
        0
    );
    assert_eq!(freetype::FT_Set_Pixel_Sizes(face, 1000, 1000), 0);
    hb_ft_font_create_referenced(face as _)
}

/// The output the font's cmap gives: digit d to glyph 2 + d, space to 1, advance 600.
fn cmap_output(scale: i32) -> Shaped {
    TEXT.bytes()
        .enumerate()
        .map(|(i, b)| {
            let g = if b == b' ' { 1 } else { 2 + (b - b'0') as u32 };
            (g, i as u32, 600 * scale)
        })
        .collect()
}

/// The output the font's program computes.
#[cfg_attr(not(feature = "font-programs"), allow(dead_code))]
fn program_output(scale: i32) -> Shaped {
    let mut sum = 0u32;
    TEXT.bytes()
        .enumerate()
        .map(|(i, b)| {
            if b == b' ' {
                (1, i as u32, 600 * scale)
            } else {
                let d = (b - b'0') as u32;
                sum += d;
                (12 + sum % 10, i as u32, 100 * (d as i32 + 1) * scale)
            }
        })
        .collect()
}

fn shapers() -> Vec<String> {
    unsafe {
        let mut p = hb_shape_list_shapers();
        let mut v = vec![];
        while !(*p).is_null() {
            v.push(std::ffi::CStr::from_ptr(*p).to_string_lossy().into_owned());
            p = p.add(1);
        }
        v
    }
}

#[test]
fn plain_font_follows_cmap() {
    unsafe {
        assert_eq!(run(blob_font(PLAIN), None), cmap_output(1));
    }
}

#[cfg(feature = "font-programs")]
#[test]
fn font_program_shapes_the_run() {
    eprintln!("shapers: {:?}", shapers());
    assert_eq!(shapers()[0], "wasm");
    unsafe {
        let ours = run(blob_font(WITH_PROGRAM), None);
        eprintln!("program output (hb_face_create): {:?}", ours);
        assert_eq!(ours, program_output(1));
        // Expected for "3729 15": running sums 3 10 12 21 . 22 27.
        assert_eq!(
            ours.iter().map(|g| g.0).collect::<Vec<_>>(),
            vec![15, 12, 14, 13, 1, 14, 19]
        );
        // The same font with the program removed, and the same font with the
        // program present but HarfBuzz told to use only the OpenType shaper.
        assert_ne!(ours, run(blob_font(PLAIN), None));
        assert_eq!(run(blob_font(WITH_PROGRAM), Some(&[b"ot\0"])), cmap_output(1));

        let ft = run(freetype_font(WITH_PROGRAM), None);
        eprintln!("program output (FreeType face, wezterm route): {:?}", ft);
        assert_eq!(ft, program_output(64));
    }
}

#[cfg(not(feature = "font-programs"))]
#[test]
fn without_feature_program_is_ignored() {
    assert!(!shapers().iter().any(|s| s == "wasm"));
    unsafe {
        assert_eq!(run(blob_font(WITH_PROGRAM), None), cmap_output(1));
        assert_eq!(run(freetype_font(WITH_PROGRAM), None), cmap_output(64));
    }
}
