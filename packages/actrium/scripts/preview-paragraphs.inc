// Index only the preview subtree. A scroll offset update must never walk the document.
- (BOOL)_previewLayoutChanged:(const MountingTransaction &)transaction
{
  for (const auto &mutation : transaction.getMutations()) {
    if (mutation.type == ShadowViewMutation::Update) {
      const auto &next = mutation.newChildShadowView;
      if (next.layoutMetrics.frame != mutation.oldChildShadowView.layoutMetrics.frame &&
          [_previewTags containsObject:@(next.tag)]) return YES;
    } else if ([_previewTags containsObject:@(mutation.parentTag)]) {
      return YES;
    }
  }
  return NO;
}

- (void)_indexPreviewView:(NSView *)view
{
  // A nested scroller owns its own viewport (for example a horizontal gallery).
  if ([view isKindOfClass:RCTScrollViewComponentView.class]) return;
  if ([view isKindOfClass:RCTViewComponentView.class]) {
    NSNumber *tag = [(RCTViewComponentView *)view reactTag];
    if (tag) [_previewTags addObject:tag];
  }
  if ([view isKindOfClass:RCTParagraphComponentView.class]) {
    RCTParagraphComponentView *paragraph = (RCTParagraphComponentView *)view;
    NSRect frame = [view convertRect:view.bounds toView:_contentView];
    for (NSInteger page = floor(NSMinY(frame) / 256); page <= floor(NSMaxY(frame) / 256); page++) {
      if (!_previewPages[@(page)]) _previewPages[@(page)] = [NSMutableArray new];
      [_previewPages[@(page)] addObject:paragraph];
    }
    [_previewActive addObject:paragraph];
    return;
  }
  for (NSView *child in view.subviews) [self _indexPreviewView:child];
}

- (void)_updatePreviewWindow
{
  NSRect visible = [_contentView convertRect:_scrollView.documentVisibleRect fromView:_scrollView.documentView];
  CGFloat height = NSHeight(visible);
  if (height <= 0) return;
  CGFloat distance = fabs(NSMinY(visible) - NSMinY(_previewWindow));
  if (NSEqualSizes(visible.size, _previewWindow.size) && distance < height / 4) return;
  // Newly indexed paragraphs start cold. Only existing images get the extra screen on reversal.
  BOOL initial = NSIsEmptyRect(_previewWindow);
  _previewWindow = visible;
  // Paint the destination first on jumps. Leave enough margin for skipped clip callbacks.
  CGFloat margin = initial ? 2 * height : MAX(kClippingLeeway + height / 4, 2 * height - 2 * distance);
  NSRect warm = NSInsetRect(visible, 0, -margin);
  NSRect keep = initial ? warm : NSInsetRect(visible, 0, -3 * height);
  // A wide table can move sideways without changing this vertical window.
  auto intersects = [](NSRect band, NSRect frame) {
    return NSMaxY(frame) > NSMinY(band) && NSMinY(frame) < NSMaxY(band);
  };
  for (RCTParagraphComponentView *paragraph in _previewActive.allObjects) {
    NSRect frame = [paragraph convertRect:paragraph.bounds toView:_contentView];
    if (!intersects(keep, frame)) {
      [paragraph actriumDeferPreviewImage:YES];
      [_previewActive removeObject:paragraph];
    } else if (initial) {
      [paragraph actriumDeferPreviewImage:NO];
    }
  }
  for (NSInteger page = floor(NSMinY(warm) / 256); page <= floor(NSMaxY(warm) / 256); page++) {
    for (RCTParagraphComponentView *paragraph in _previewPages[@(page)]) {
      if ([_previewActive containsObject:paragraph]) continue;
      NSRect frame = [paragraph convertRect:paragraph.bounds toView:_contentView];
      if (!intersects(warm, frame)) continue;
      [paragraph actriumDeferPreviewImage:NO];
      [_previewActive addObject:paragraph];
    }
  }
}

- (void)_resetPreviewWindow
{
  NSDictionary *previous = _previewPages;
  _previewWindow = NSZeroRect;
  _previewPages = nil;
  _previewActive = nil;
  _previewTags = nil;
  [self _restoreDetachedParagraphs:previous];
}

- (void)_restoreDetachedParagraphs:(NSDictionary *)previous
{
  // Reflow can move hundreds of paragraphs. Do not invalidate images that remain deferred.
  for (NSArray *page in previous.allValues) {
    for (RCTParagraphComponentView *paragraph in page) {
      if (![_previewActive containsObject:paragraph]) [paragraph actriumDeferPreviewImage:NO];
    }
  }
}

- (void)_mountPreview:(const MountingTransaction &)transaction
{
  if (!_contentView || _props->nativeId != "actrium-markdown-preview") {
    if (_previewPages) [self _resetPreviewWindow];
    return;
  }
  if (!_previewPages || [self _previewLayoutChanged:transaction]) {
    NSDictionary *previous = _previewPages;
    _previewWindow = NSZeroRect;
    _previewPages = [NSMutableDictionary new];
    _previewActive = [NSMutableSet new];
    _previewTags = [NSMutableSet new];
    if (self.reactTag) [_previewTags addObject:self.reactTag];
    [self _indexPreviewView:_contentView];
    [self _restoreDetachedParagraphs:previous];
  }
  [self _updatePreviewWindow];
}
