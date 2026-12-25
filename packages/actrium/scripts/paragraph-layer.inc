// Let AppKit composite an unchanged paragraph when scrolling exposes a new strip.
// Keep only the current layer contents. Large paragraphs use AppKit's tiled drawing.
- (BOOL)wantsUpdateLayer
{
  CGFloat scale = self.window.backingScaleFactor ?: 2;
  return self.bounds.size.width * self.bounds.size.height * scale * scale <= 2048 * 2048;
}

- (void)setActriumPreviewDeferred:(BOOL)deferred
{
  if (_actriumPreviewDeferred == deferred) return;
  _actriumPreviewDeferred = deferred;
  if (deferred) [self clearParagraph];
  else [self invalidateParagraph];
}

- (void)invalidateParagraph
{
  _paragraphDirty = YES;
  self.needsDisplay = YES;
}

- (void)clearParagraph
{
  self.layer.contents = nil;
  _paragraphColorSpace = nil;
  [_highlightLayer removeFromSuperlayer];
  _highlightLayer = nil;
  _paragraphDirty = YES;
}

- (void)viewDidChangeBackingProperties
{
  [super viewDidChangeBackingProperties];
  // Reattaching a clipped row also sends this notification on the same screen.
  // Check the backing used to render the image when the layer is displayed.
  self.needsDisplay = YES;
}

- (void)viewDidChangeEffectiveAppearance
{
  [super viewDidChangeEffectiveAppearance];
  [self invalidateParagraph];
}

- (void)setFrameSize:(NSSize)size
{
  BOOL resized = !NSEqualSizes(self.frame.size, size);
  [super setFrameSize:size];
  if (resized) [self invalidateParagraph];
}

- (void)updateLayer
{
  [super updateLayer];
  CALayer *layer = self.layer;
  if (_actriumPreviewDeferred || !_state || CGRectIsEmpty(self.bounds)) {
    [self clearParagraph];
    return;
  }
  CGFloat scale = self.window.backingScaleFactor ?: (layer.contentsScale ?: 1);
  NSColorSpace *space = self.window.colorSpace;
  if (!_paragraphDirty && layer.contents && _paragraphScale == scale &&
      (space == _paragraphColorSpace || [space isEqual:_paragraphColorSpace])) {
    if (layer.contentsScale != scale) layer.contentsScale = scale;
    return;
  }

  CGSize size = self.bounds.size;
  CGColorSpaceRef color = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
  CGContextRef bitmap = CGBitmapContextCreate(NULL, ceil(size.width * scale), ceil(size.height * scale),
                                             8, 0, color, kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Host);
  CGColorSpaceRelease(color);
  if (!bitmap) {
    [self clearParagraph];
    RCTLogError(@"Could not allocate paragraph backing for %@", NSStringFromSize(size));
    return;
  }
  [NSGraphicsContext saveGraphicsState];
  @try {
    CGContextTranslateCTM(bitmap, 0, CGBitmapContextGetHeight(bitmap));
    CGContextScaleCTM(bitmap, scale, -scale);
    NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithCGContext:bitmap flipped:YES];
    [self drawRect:self.bounds];
    CGImageRef image = CGBitmapContextCreateImage(bitmap);
    if (!image) {
      [self clearParagraph];
      RCTLogError(@"Could not snapshot paragraph backing for %@", NSStringFromSize(size));
      return;
    }
    layer.contentsScale = scale;
    layer.contents = (__bridge id)image;
    CGImageRelease(image);
    _paragraphScale = scale;
    _paragraphColorSpace = space;
    _paragraphDirty = NO;
  } @finally {
    [NSGraphicsContext restoreGraphicsState];
    CGContextRelease(bitmap);
  }
}
