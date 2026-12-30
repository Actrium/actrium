#pragma once
#import <CoreText/CoreText.h>
#import <string>

// Convert simple labels to path commands using the OS font cascade. This is
// called only on the Rust worker. No UIKit or AppKit views are accessed.
static void AppendElement(void *context, const CGPathElement *element) {
  auto &commands = *static_cast<std::string *>(context);
  const char names[] = {'M', 'L', 'Q', 'C', 'Z'};
  const int counts[] = {1, 1, 2, 3, 0};
  commands += names[element->type];
  for (int i = 0; i < counts[element->type]; ++i) {
    const CGPoint point = element->points[i];
    char buffer[64];
    int n = snprintf(buffer, sizeof(buffer), "%.3f %.3f ", point.x, point.y);
    if (n > 0 && n < (int)sizeof(buffer)) commands.append(buffer, n);
  }
}

static bool AppendRun(CGMutablePathRef outline, CTRunRef run, double x, double y) {
  auto font = (CTFontRef)CFDictionaryGetValue(CTRunGetAttributes(run), kCTFontAttributeName);
  if (!font) return false;
  for (CFIndex index = 0; index < CTRunGetGlyphCount(run); ++index) {
    CGGlyph glyph;
    CGPoint point;
    CTRunGetGlyphs(run, CFRangeMake(index, 1), &glyph);
    CTRunGetPositions(run, CFRangeMake(index, 1), &point);
    if (!glyph) return false;
    CGAffineTransform tx = CGAffineTransformMake(1, 0, 0, -1, x + point.x, y - point.y);
    CGPathRef shape = CTFontCreatePathForGlyph(font, glyph, &tx);
    if (shape) {
      CGPathAddPath(outline, NULL, shape);
      CGPathRelease(shape);
    } else if (!CGRectIsEmpty(CTFontGetBoundingRectsForGlyphs(font, kCTFontOrientationDefault, &glyph, NULL, 1))) {
      return false;
    }
  }
  return true;
}

static size_t OutlineText(const uint8_t *bytes, size_t length, double size, double x, double y,
                          double anchor, bool bold, uint8_t *buffer, size_t capacity) {
  @autoreleasepool {
    NSString *text = [[NSString alloc] initWithBytes:bytes length:length encoding:NSUTF8StringEncoding];
    if (!text) return 0;
    CTFontRef font = CTFontCreateWithName(bold ? CFSTR("Helvetica-Bold") : CFSTR("Helvetica"), size, NULL);
    NSDictionary *attributes = @{(__bridge NSString *)kCTFontAttributeName : (__bridge id)font};
    NSAttributedString *label = [[NSAttributedString alloc] initWithString:text attributes:attributes];
    CFRelease(font);
    CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)label);
    x -= anchor * CTLineGetTypographicBounds(line, NULL, NULL, NULL);
    CGMutablePathRef path = CGPathCreateMutable();
    CFArrayRef runs = CTLineGetGlyphRuns(line);
    bool ok = true;
    for (CFIndex i = 0; ok && i < CFArrayGetCount(runs); ++i) {
      ok = AppendRun(path, (CTRunRef)CFArrayGetValueAtIndex(runs, i), x, y);
    }
    std::string commands;
    if (ok) CGPathApply(path, &commands, AppendElement);
    CGPathRelease(path);
    CFRelease(line);
    if (commands.size() > capacity) return 0;
    memcpy(buffer, commands.data(), commands.size());
    return commands.size();
  }
}
