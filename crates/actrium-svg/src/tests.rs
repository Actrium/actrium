use super::*;
use crate::raster::render;

pub(crate) const SQUARE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect fill="red" width="1" height="1"/></svg>"#;

#[test]
fn draws_transparent_premultiplied_rgba() {
    let data = render(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 2 1"><path fill="red" fill-opacity=".5" d="M0 0H1V1H0Z"/></svg>"#,2,1,1).unwrap();
    assert_eq!(&data[..], &[128, 0, 0, 128, 0, 0, 0, 0]);
}

#[test]
fn meets_viewbox_at_each_alignment() {
    for i in 0..3 {
        let row = render(SQUARE, 3, 1, i).unwrap();
        assert_eq!(row.chunks_exact(4).position(|p| p[3] > 0), Some(i as usize));
        assert_eq!(row.chunks_exact(4).filter(|p| p[3] > 0).count(), 1);
    }
}

#[test]
fn rejects_unsafe_or_expensive_inputs() {
    for body in [
        r#"<image href="file:///tmp/x"/>"#,
        r#"<use href="https://example.org/x"/>"#,
        r#"<feImage href="data:x"/>"#,
        "<script/>",
        "<foreignObject/>",
        "<animate/>",
        r#"<g filter="url(x)"/>"#,
    ] {
        let xml = SQUARE.replace("</svg>", &format!("{body}</svg>"));
        assert!(render(&xml, 16, 16, 1).is_err(), "{body}");
    }
    for (w, h, align) in [
        (0, 10, 1),
        (100, 0, 1),
        (u32::MAX, 2, 0),
        (4096, 4096, 2),
        (10, 10, 4),
    ] {
        assert!(!valid_request(SQUARE.len(), w, h, align));
    }
    assert!(!valid_request(MAX_BYTES + 1, 10, 10, 0));
    assert!(render("not svg", 8, 8, 1).is_err());
    assert!(render(&format!("<!DOCTYPE svg>{SQUARE}"), 8, 8, 1).is_err());
}

#[test]
fn delivers_off_thread_and_cancels_queued_work_once() {
    use std::{sync::mpsc, thread, time::Duration};
    let main = thread::current().id();
    let (tx, rx) = mpsc::channel();
    let (hold, wait) = mpsc::channel();
    let first = tx.clone();
    let id = worker::submit(
        SQUARE,
        8,
        8,
        1,
        Box::new(move |data| {
            first
                .send((thread::current().id(), data.map(<[u8]>::len)))
                .unwrap();
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
        }),
    );
    assert_ne!(id, 0);
    let (worker, size) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_ne!(main, worker);
    assert_eq!(size, Some(256));
    let id = worker::submit(
        SQUARE,
        8,
        8,
        1,
        Box::new(move |data| {
            tx.send((thread::current().id(), data.map(<[u8]>::len)))
                .unwrap();
        }),
    );
    actrium_svg_cancel(id);
    hold.send(()).unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        (worker, None)
    );
    assert!(rx.recv().is_err());
}

#[test]
fn ffi_refuses_invalid_input_without_accepting_ownership() {
    extern "C" fn done(_: *mut c_void, _: *const u8, _: usize) {}
    // SAFETY: The null input must be rejected before a slice is constructed.
    let bad = unsafe {
        actrium_svg_submit(
            std::ptr::null(),
            1,
            4,
            4,
            1,
            std::ptr::null_mut(),
            Some(done),
        )
    };
    assert_eq!(bad, 0);
    let invalid = [255u8];
    // SAFETY: The input is valid for one byte.
    let bad = unsafe {
        actrium_svg_submit(
            invalid.as_ptr(),
            1,
            4,
            4,
            1,
            std::ptr::null_mut(),
            Some(done),
        )
    };
    assert_eq!(bad, 0);
}

#[test]
fn unused_filter_definitions_do_not_require_the_vector_backend() {
    let xml = SQUARE.replace(
        "<rect",
        r#"<defs><filter id="shadow"><feDropShadow dx="4"/></filter></defs><rect"#,
    );
    assert_eq!(
        render(&xml, 2, 2, 1).unwrap(),
        render(SQUARE, 2, 2, 1).unwrap()
    );
    let filtered = xml.replace("<rect", r#"<rect style="filter: url(#shadow)""#);
    assert!(render(&filtered, 2, 2, 1).is_err());
}

#[test]
fn ffi_owns_input_and_delivers_matching_rgba_from_the_worker() {
    use std::sync::mpsc;
    use std::time::Duration;
    type Reply = mpsc::Sender<Vec<u8>>;
    extern "C" fn complete(ptr: *mut c_void, pixels: *const u8, len: usize) {
        // SAFETY: A successful submission owns exactly one boxed sender.
        let tx = unsafe { Box::from_raw(ptr.cast::<Reply>()) };
        let image = if pixels.is_null() {
            Vec::new()
        } else {
            // SAFETY: The callback borrows the given byte slice until it returns.
            unsafe { std::slice::from_raw_parts(pixels, len) }.to_vec()
        };
        let _ = tx.send(image);
    }
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let ctx = Box::into_raw(Box::new(tx));
    let source = SQUARE.to_string();
    // SAFETY: Source lives until return and the sender until completion.
    let ticket = unsafe {
        actrium_svg_submit(
            source.as_ptr(),
            source.len(),
            1,
            1,
            1,
            ctx.cast(),
            Some(complete),
        )
    };
    drop(source);
    assert_ne!(ticket, 0);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        [255, 0, 0, 255]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn renders_text_with_the_native_font_database() {
    let paths = c"/System/Library/Fonts/Helvetica.ttc";
    // SAFETY: A static C string is valid throughout native registration.
    unsafe {
        raster::actrium_svg_apple_fonts(paths.as_ptr());
    }
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 24"><text x="3" y="18" font-family="Helvetica" font-size="14">Chart</text></svg>"#;
    let pixels = render(svg, 64, 24, 1).unwrap();
    assert!(pixels.chunks_exact(4).filter(|p| p[3] > 0).count() > 20);
}
