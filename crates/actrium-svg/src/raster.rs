use resvg::{tiny_skia, usvg};
use std::sync::{Arc, OnceLock};

pub type Pixels = Arc<[u8]>;

#[cfg(target_vendor = "apple")]
fn font_paths() -> (&'static str, Vec<std::path::PathBuf>) {
    let paths = APPLE_FONTS
        .get()
        .into_iter()
        .flat_map(|list| list.lines())
        .map(Into::into)
        .collect();
    ("Helvetica", paths)
}

#[cfg(not(target_vendor = "apple"))]
fn font_paths() -> (&'static str, Vec<std::path::PathBuf>) {
    #[cfg(target_os = "android")]
    let (base, family, files) = (
        std::path::PathBuf::from("/system/fonts"),
        "Roboto",
        &[
            "Roboto-Regular.ttf",
            "Roboto-Bold.ttf",
            "NotoSansCJK-Regular.ttc",
            "NotoSans-Regular.ttf",
        ],
    );
    #[cfg(windows)]
    let (base, family, files) = (
        std::path::PathBuf::from(
            std::env::var_os("SYSTEMROOT").unwrap_or_else(|| r"C:\Windows".into()),
        )
        .join("Fonts"),
        "Arial",
        &[
            "arial.ttf",
            "arialbd.ttf",
            "segoeui.ttf",
            "msyh.ttc",
            "simsun.ttc",
        ],
    );
    #[cfg(not(any(windows, target_os = "android")))]
    let (base, family, files) = (
        std::path::PathBuf::from("/usr/share/fonts/truetype"),
        "DejaVu Sans",
        &["dejavu/DejaVuSans.ttf", "wqy/wqy-zenhei.ttc"],
    );
    (family, files.iter().map(|file| base.join(file)).collect())
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let (family, paths) = font_paths();
            let mut db = usvg::fontdb::Database::new();
            for path in paths {
                if path.is_file()
                    && let Err(err) = db.load_font_file(&path)
                {
                    log::warn!("Cannot open SVG font {}: {err}", path.display());
                }
            }
            db.set_serif_family(family);
            db.set_sans_serif_family(family);
            Arc::new(db)
        })
        .clone()
}

fn validate(doc: &roxmltree::Document<'_>) -> Result<bool, &'static str> {
    if doc.root_element().tag_name().name() != "svg" {
        return Err("missing SVG root");
    }
    let mut text = false;
    for node in doc.descendants().filter(|n| n.is_element()) {
        if node.ancestors().take(65).count() > 64 {
            return Err("too deeply nested");
        }
        if node.has_attribute("filter")
            || node.attribute("style").is_some_and(|s| {
                s.split(';').any(|pair| {
                    pair.split_once(':')
                        .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case("filter"))
                })
            })
        {
            return Err("unsupported filter");
        }
        match node.tag_name().name() {
            "text" | "tspan" => text = true,
            "image" | "feImage" | "foreignObject" | "script" | "animate" | "animateMotion"
            | "animateTransform" | "set" | "pattern" | "style" => {
                return Err("unsupported SVG element");
            }
            _ => {}
        }
        if node
            .attributes()
            .any(|a| a.name() == "href" && !a.value().starts_with('#'))
        {
            return Err("non-local SVG reference");
        }
    }
    Ok(text)
}

pub fn render(svg: &str, w: u32, h: u32, align: u8) -> Result<Pixels, &'static str> {
    if !super::valid_request(svg.len(), w, h, align) {
        return Err("invalid dimensions");
    }
    let opts = roxmltree::ParsingOptions {
        nodes_limit: 24_000,
        ..Default::default()
    };
    let xml = roxmltree::Document::parse_with_options(svg, opts).map_err(|_| "invalid XML")?;
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if validate(&xml)? {
        options.fontdb = fonts();
        if options.fontdb.is_empty() {
            return Err("missing fonts");
        }
    }
    #[cfg(target_os = "ios")]
    let outlined = crate::labels::outlined(svg, &xml)?;
    #[cfg(target_os = "ios")]
    let xml = match outlined.as_deref() {
        Some(s) => roxmltree::Document::parse(s).map_err(|_| "invalid outlined SVG")?,
        None => xml,
    };
    let tree = usvg::Tree::from_xmltree(&xml, &options).map_err(|_| "invalid SVG")?;
    if tree.root().children().is_empty() {
        return Err("no drawable contents");
    }
    let size = tree.size();
    let scale = (w as f32 / size.width()).min(h as f32 / size.height());
    let x = (w as f32 - size.width() * scale) * 0.5 * align as f32;
    let y = (h as f32 - size.height() * scale) * 0.5;
    let matrix = tiny_skia::Transform::from_row(scale, 0., 0., scale, x, y);
    let mut image = tiny_skia::Pixmap::new(w, h).ok_or("bitmap size")?;
    resvg::render(&tree, matrix, &mut image.as_mut());
    Ok(image.take().into())
}

// Installed by the Apple adapter from CoreText before submitting its first job.
// Installed fonts can live under OS-managed asset paths outside /System/Library.
#[cfg(target_vendor = "apple")]
static APPLE_FONTS: OnceLock<String> = OnceLock::new();

#[cfg(target_vendor = "apple")]
#[unsafe(no_mangle)]
/// # Safety
/// This is a trusted native call. paths is a NUL-terminated list of font paths.
pub unsafe extern "C" fn actrium_svg_apple_fonts(paths: *const std::ffi::c_char) {
    if paths.is_null() {
        return;
    }
    // SAFETY: The caller passes an immutable C string for this call.
    if let Ok(paths) = unsafe { std::ffi::CStr::from_ptr(paths) }.to_str() {
        APPLE_FONTS.get_or_init(|| paths.to_string());
    }
}
