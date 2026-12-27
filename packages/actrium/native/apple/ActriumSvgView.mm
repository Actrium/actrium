#import <React/RCTViewManager.h>
#import <CoreText/CoreText.h>
#import <QuartzCore/QuartzCore.h>
#import "actrium_svg.h"

#if TARGET_OS_OSX
#import <AppKit/AppKit.h>
#define ActriumPlatformView NSView
#else
#import <UIKit/UIKit.h>
#import "ActriumSvgText.h"
#define ActriumPlatformView UIView
#endif

static void InstallFonts(void) {
  static dispatch_once_t once;
  dispatch_once(&once, ^{
#if !TARGET_OS_OSX
    actrium_svg_text_callback(OutlineText);
#endif
    NSMutableArray<NSString *> *paths = [NSMutableArray array];
    NSArray *families = @[@"Helvetica", @"HelveticaNeue"];
#if TARGET_OS_OSX
    families = [families arrayByAddingObjectsFromArray:@[@"STHeitiSC-Light", @"HiraginoSansGB-W3"]];
#endif
    for (NSString *name in families) {
      CTFontRef font = CTFontCreateWithName((__bridge CFStringRef)name, 14, NULL);
      NSURL *url = CFBridgingRelease(CTFontCopyAttribute(font, kCTFontURLAttribute));
      if (url.isFileURL && ![paths containsObject:url.path]) [paths addObject:url.path];
      CFRelease(font);
    }
    actrium_svg_apple_fonts([paths componentsJoinedByString:@"\n"].UTF8String);
  });
}

@interface ActriumSvgView : ActriumPlatformView
@property(nonatomic, copy) NSString *xml;
@property(nonatomic, assign) NSInteger align;
@property(nonatomic, copy) RCTDirectEventBlock onRasterError;
@end

typedef void (^ActriumSvgResult)(const uint8_t *, size_t);

static void Complete(void *context, const uint8_t *pixels, size_t length) {
  @autoreleasepool {
    ActriumSvgResult result = (__bridge_transfer ActriumSvgResult)context;
    result(pixels, length);
  }
}

// Copy the borrowed worker buffer before returning to Rust. The UI receives
// an immutable image and never builds an SVG path or transports pixel data to JS.
static id MakeImage(const uint8_t *pixels, size_t length, size_t width, size_t height) {
  if (!pixels || length != width * height * 4) return nil;
  NSData *data = [NSData dataWithBytes:pixels length:length];
  CGDataProviderRef provider = CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
  CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGImageRef image = CGImageCreate(width, height, 8, 32, width * 4, space,
      (CGBitmapInfo)kCGImageAlphaPremultipliedLast | (CGBitmapInfo)kCGBitmapByteOrder32Big, provider, NULL, false,
      kCGRenderingIntentDefault);
  CGDataProviderRelease(provider);
  CGColorSpaceRelease(space);
  return CFBridgingRelease(image);
}

@implementation ActriumSvgView {
  uint64_t _ticket;
  NSUInteger _generation;
  CGSize _size;
  id _bitmap;
  BOOL _scheduled;
}

- (void)dealloc {
  actrium_svg_cancel(_ticket);
}

- (void)invalidateRequest {
  actrium_svg_cancel(_ticket);
  _ticket = 0;
  _generation++;
  _size = CGSizeZero;
}

- (void)setXml:(NSString *)xml {
  if ([_xml isEqualToString:xml]) return;
  _xml = [xml copy];
  [self invalidateRequest];
  [self present:nil];
  [self schedule];
}

- (void)setAlign:(NSInteger)align {
  if (_align == align) return;
  _align = align;
  [self invalidateRequest];
  [self schedule];
}

- (void)present:(id)image {
  _bitmap = image;
#if TARGET_OS_OSX
  self.wantsLayer = YES;
#endif
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.layer.contents = image;
  [CATransaction commit];
}

- (void)schedule {
  if (_scheduled) return;
  _scheduled = YES;
  __weak ActriumSvgView *weakSelf = self;
  dispatch_async(dispatch_get_main_queue(), ^{
    ActriumSvgView *view = weakSelf;
    if (!view) return;
    view->_scheduled = NO;
    [view drawIfNeeded];
  });
}

- (void)drawIfNeeded {
  if (!self.window || !_xml.length) return;
#if TARGET_OS_OSX
  CGFloat scale = self.window.backingScaleFactor;
#else
  CGFloat scale = self.traitCollection.displayScale;
#endif
  CGFloat w = round(self.bounds.size.width * scale);
  CGFloat h = round(self.bounds.size.height * scale);
  if (!(w > 0 && h > 0) || CGSizeEqualToSize(_size, CGSizeMake(w, h))) return;
  [self invalidateRequest];
  _size = CGSizeMake(w,h);
  if (w > 8192 || h > 8192) {
    [self complete:nil generation:_generation];
    return;
  }
  InstallFonts();
  NSUInteger generation = _generation;
  __weak ActriumSvgView *weakSelf = self;
  ActriumSvgResult done = ^(const uint8_t *bytes, size_t count) {
    id image = MakeImage(bytes, count, (size_t)w, (size_t)h);
    dispatch_async(dispatch_get_main_queue(), ^{
      [weakSelf complete:image generation:generation];
    });
  };
  void *context = (__bridge_retained void *)[done copy];
  NSData *data = [_xml dataUsingEncoding:NSUTF8StringEncoding];
  _ticket = actrium_svg_submit((const uint8_t *)data.bytes, data.length, (uint32_t)w,
      (uint32_t)h, (uint8_t)_align, context, Complete);
  if (!_ticket) Complete(context, nullptr, 0);
}

- (void)complete:(id)image generation:(NSUInteger)generation {
  if (generation != _generation) return;
  _ticket = 0;
  if (image) [self present:image];
  else if (self.onRasterError) self.onRasterError(@{});
}

#if TARGET_OS_OSX
- (BOOL)wantsUpdateLayer { return YES; }
- (void)updateLayer { self.layer.contents = _bitmap; }
- (void)viewDidChangeBackingProperties {
  [super viewDidChangeBackingProperties];
  [self schedule];
}
- (void)layout {
  [super layout];
  [self schedule];
}
- (void)viewDidMoveToWindow {
  [super viewDidMoveToWindow];
#else
- (void)layoutSubviews {
  [super layoutSubviews];
  [self schedule];
}
- (void)didMoveToWindow {
  [super didMoveToWindow];
#endif
  if (self.window) [self schedule];
  else [self invalidateRequest];
}
@end

@interface ActriumSvgManager : RCTViewManager
@end
@implementation ActriumSvgManager
RCT_EXPORT_MODULE(ActriumSvg)
RCT_EXPORT_VIEW_PROPERTY(xml, NSString)
RCT_EXPORT_VIEW_PROPERTY(align, NSInteger)
RCT_EXPORT_VIEW_PROPERTY(onRasterError, RCTDirectEventBlock)
- (ActriumPlatformView *)view { return [ActriumSvgView new]; }
@end
