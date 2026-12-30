//! Apple fonts can advertise glyph IDs without readable outlines. Ask CoreText
//! for paths on the raster worker for plain non-ASCII labels. Unsupported text
//! layout falls back to the vector view as a unit, never to a partial label.
use roxmltree::{Document, Node};
use std::sync::OnceLock;

type Outline =
    unsafe extern "C" fn(*const u8, usize, f64, f64, f64, f64, bool, *mut u8, usize) -> usize;
static OUTLINE: OnceLock<Outline> = OnceLock::new();

/// # Safety
/// The native renderer supplies a thread-safe process-lifetime callback that
/// writes only ASCII path data and never exceeds the provided buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn actrium_svg_text_callback(callback: Outline) {
    OUTLINE.get_or_init(|| callback);
}

fn property<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.ancestors().find_map(|el| {
        el.attribute("style")
            .and_then(|style| {
                style
                    .split(';')
                    .filter_map(|entry| entry.split_once(':'))
                    .find(|(k, _)| k.trim() == name)
                    .map(|(_, v)| v.trim())
            })
            .or_else(|| el.attribute(name))
    })
}

fn number(value: &str) -> Result<f64, &'static str> {
    value
        .trim_end_matches("px")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && v.abs() < 1_000_000.)
        .ok_or("unsupported SVG text units")
}

fn path(node: Node<'_, '_>, text: &str, cb: Outline) -> Result<String, &'static str> {
    if node.children().count() != 1
        || text.len() > 2048
        || ["dx", "dy", "rotate", "writing-mode", "letter-spacing"]
            .iter()
            .any(|n| node.has_attribute(*n))
    {
        return Err("complex text layout");
    }
    let size = number(property(node, "font-size").ok_or("inherited font size")?)?;
    if !(1.0..=512.).contains(&size) {
        return Err("unsupported text size");
    }
    let x = number(node.attribute("x").unwrap_or("0"))?;
    let mut y = number(node.attribute("y").unwrap_or("0"))?;
    match property(node, "dominant-baseline") {
        Some("central" | "middle") => y += 0.35 * size,
        None | Some("auto" | "alphabetic") => {}
        _ => return Err("unsupported text baseline"),
    }
    let anchor = match property(node, "text-anchor") {
        Some("middle") => 0.5,
        Some("end") => 1.,
        _ => 0.,
    };
    let bold = matches!(
        property(node, "font-weight"),
        Some("bold" | "600" | "700" | "800" | "900")
    );
    let mut buf = vec![0u8; (text.len() * 4096).clamp(8192, 512 * 1024)];
    // SAFETY: Both slices are live for this synchronous callback.
    let len = unsafe {
        cb(
            text.as_ptr(),
            text.len(),
            size,
            x,
            y,
            anchor,
            bold,
            buf.as_mut_ptr(),
            buf.len(),
        )
    };
    if len == 0 || len > buf.len() {
        return Err("no native label outline");
    }
    buf.truncate(len);
    String::from_utf8(buf).map_err(|_| "invalid label outline")
}

pub fn outlined(svg: &str, doc: &Document<'_>) -> Result<Option<String>, &'static str> {
    let Some(cb) = OUTLINE.get() else {
        return Ok(None);
    };
    let mut out = String::new();
    let mut start = 0;
    for node in doc.descendants().filter(|n| n.has_tag_name("text")) {
        if !node
            .descendants()
            .filter(|n| n.is_text())
            .any(|n| !n.text().unwrap_or("").is_ascii())
        {
            continue;
        }
        let range = node.range();
        let source = &svg[range.clone()];
        let label = node.text().ok_or("empty text")?;
        let content = node.first_child().ok_or("missing text")?.range().start - range.start;
        if !source.starts_with("<text") || content < 6 || node.has_attribute("d") {
            return Err("invalid label");
        }
        let data = path(node, label, *cb)?;
        out.push_str(&svg[start..range.start]);
        out.push_str("<path");
        out.push_str(&source[5..content - 1]);
        out.push_str(" d=\"");
        out.push_str(&data);
        out.push_str("\"/>");
        start = range.end;
        if out.len() > 4 * 1024 * 1024 {
            return Err("text outline budget");
        }
    }
    if start == 0 {
        return Ok(None);
    }
    out.push_str(&svg[start..]);
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn outline(
        _text: *const u8,
        _size: usize,
        font: f64,
        x: f64,
        y: f64,
        anchor: f64,
        bold: bool,
        dst: *mut u8,
        capacity: usize,
    ) -> usize {
        let bytes = b"M0 0 L5 5 Z";
        if (font, x, y, anchor, bold) != (12., 10., 8., 0.5, true) || capacity < bytes.len() {
            return 0;
        }
        // SAFETY: The caller provided capacity bytes for this invocation.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
        bytes.len()
    }

    #[test]
    fn substitutes_only_simple_labels_and_keeps_their_parent_transform() {
        // SAFETY: This callback has static lifetime and checks its buffer size.
        unsafe {
            actrium_svg_text_callback(outline);
        }
        let svg = r#"<svg><g style="font-size:12px;font-weight:bold" transform="translate(1)">
            <text x="10" y="8" text-anchor="middle" fill="red">&#x5317;</text>
            <text>ASCII</text></g></svg>"#;
        let xml = Document::parse(svg).unwrap();
        let result = outlined(svg, &xml).unwrap().unwrap();
        let changed = Document::parse(&result).unwrap();
        let path = changed
            .descendants()
            .find(|n| n.has_tag_name("path"))
            .unwrap();
        assert_eq!(path.attribute("d"), Some("M0 0 L5 5 Z"));
        assert_eq!(path.attribute("fill"), Some("red"));
        assert_eq!(
            path.parent().unwrap().attribute("transform"),
            Some("translate(1)")
        );
        assert!(result.contains("<text>ASCII</text>"));
        let nested = svg.replace("&#x5317;", "<tspan>&#x5317;</tspan>");
        assert!(outlined(&nested, &Document::parse(&nested).unwrap()).is_err());
    }
}
