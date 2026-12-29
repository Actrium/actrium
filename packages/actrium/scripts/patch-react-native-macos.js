const fs = require('fs');
const path = require('path');

const packageRoot = path.join(__dirname, '..', 'node_modules', 'react-native-macos');
const runtimePropsOnly = process.argv.includes('--runtime-props-only');

function patchFile(relativePath, patcher, required = false) {
  const filePath = path.join(packageRoot, relativePath);
  if (!fs.existsSync(filePath)) {
    if (required) throw new Error(`Missing React Native macOS source: ${filePath}`);
    return;
  }

  const before = fs.readFileSync(filePath, 'utf8');
  const after = patcher(before);
  if (after !== before) {
    fs.writeFileSync(filePath, after);
  }
}

function replaceRequired(source, anchor, replacement) {
  if (source.includes(replacement)) return source;
  if (source.split(anchor).length !== 2) {
    throw new Error(`Unrecognized React Native macOS patch location: ${anchor}`);
  }
  return source.replace(anchor, replacement);
}

function insertBefore(source, anchor, addition) {
  return replaceRequired(source, anchor, addition + anchor);
}

// RuntimeApp surface props can contain browsing history and bookmarks.
patchFile('Libraries/ReactNative/AppRegistryImpl.js', (source) => {
  const logGuard = "if (appKey !== 'LogBox') {";
  const redactedGuard = "if (appKey !== 'LogBox' && appKey !== 'RuntimeApp') {";
  const unpatched = source.split(logGuard).length - 1;
  const patched = source.split(redactedGuard).length - 1;
  if (unpatched + patched !== 2) {
    throw new Error('React Native macOS AppRegistry logging changed. Update the RuntimeApp props redaction.');
  }
  return source.replaceAll(logGuard, redactedGuard);
}, runtimePropsOnly);

patchFile('Libraries/Components/ScrollView/ScrollViewNativeComponent.js', (source) =>
  insertBefore(source, '          alwaysBounceHorizontal: true,\n',
    "          ...(Platform.OS === 'macos' && { actriumScrollToEndOnLayout: true }),\n"),
  true,
);

patchFile('Libraries/Components/ScrollView/ScrollViewNativeComponentType.js', (source) =>
  insertBefore(source, '  scrollEventThrottle?: ?number,\n', '  actriumScrollToEndOnLayout?: ?boolean,\n'),
  true,
);

if (runtimePropsOnly) process.exit(0);

patchFile('React/Fabric/Mounting/ComponentViews/Text/RCTParagraphComponentView.mm', source => {
  const layer = fs.readFileSync(path.join(__dirname, 'paragraph-layer.inc'), 'utf8') + '\n';
  source = insertBefore(source, '#import <React/RCTViewAccessibilityElement.h>', '#import <React/RCTLog.h>\n');
  const draw = '- (void)drawRect:(CGRect)rect\n';
  const start = source.indexOf('// Let AppKit composite an unchanged paragraph');
  if (start === -1) {
    source = insertBefore(source, draw, layer);
  } else {
    const end = source.indexOf(draw, start);
    if (end === -1) throw new Error('Missing drawRect after the macOS paragraph layer patch');
    source = replaceRequired(source, source.slice(start, end), layer);
  }
  source = insertBefore(source, '  CAShapeLayer *_highlightLayer;\n', '  BOOL _paragraphDirty;\n');
  source = insertBefore(source, '  BOOL _paragraphDirty;\n',
    '  CGFloat _paragraphScale;\n  NSColorSpace *_paragraphColorSpace;\n');
  source = insertBefore(source, '@property (nonatomic) ParagraphAttributes paragraphAttributes;\n',
    '- (void)invalidateParagraph;\n- (void)clearParagraph;\n');
  source = insertBefore(source, '- (void)invalidateParagraph;\n',
    '@property (nonatomic, assign) BOOL actriumPreviewDeferred;\n');
  source = insertBefore(source, '- (NSString *)description\n', [
    '- (void)actriumDeferPreviewImage:(BOOL)deferred',
    '{',
    '  _textView.actriumPreviewDeferred = deferred;',
    '}',
    '',
  ].join('\n'));
  source = insertBefore(source, '  _textView.state = nullptr;\n', '  [_textView clearParagraph];\n');
  source = insertBefore(source, '  [_textView clearParagraph];\n  _textView.state = nullptr;',
    '  _textView.actriumPreviewDeferred = NO;\n');
  source = insertBefore(source, '  _paragraphAttributes = newParagraphProps.paragraphAttributes;\n',
    '  if (_paragraphAttributes != newParagraphProps.paragraphAttributes) [_textView invalidateParagraph];\n');
  source = replaceRequired(source, '  _textView.layoutMetrics = _layoutMetrics;\n  [_textView setNeedsDisplay];',
    '  if (_textView.layoutMetrics.getContentFrame() != _layoutMetrics.getContentFrame()) [_textView invalidateParagraph];\n' +
    '  _textView.layoutMetrics = _layoutMetrics;');
  source = replaceRequired(source, '  _textView.state = std::static_pointer_cast<const ParagraphShadowNode::ConcreteState>(state);\n  [_textView setNeedsDisplay];',
    '  _textView.state = std::static_pointer_cast<const ParagraphShadowNode::ConcreteState>(state);\n  [_textView invalidateParagraph];');
  return source;
}, true);

patchFile('ReactCommon/hermes/executor/HermesExecutorFactory.cpp', (source) => {
  if (source.includes('#include <thread>')) {
    return source;
  }
  return source.replace(
    '#include "HermesExecutorFactory.h"\n',
    '#include "HermesExecutorFactory.h"\n\n#include <thread>\n',
  );
});

patchFile('ReactCommon/react/runtime/hermes/HermesInstance.cpp', (source) => {
  if (source.includes('#if !TARGET_OS_OSX')) {
    return source.replace('    #if !TARGET_OS_OSX', '#if !TARGET_OS_OSX');
  }
  return source.replace(
    '  void unstable_initializeOnJsThread() override {\n    runtime_->registerForProfiling();\n  }\n',
    '  void unstable_initializeOnJsThread() override {\n#if !TARGET_OS_OSX\n    runtime_->registerForProfiling();\n#endif\n  }\n',
  );
});

patchFile('scripts/codegen/generate-artifacts-executor/utils.js', (source) =>
  source.replace(
    'if (dependency === REACT_NATIVE) {',
    "if (dependency === REACT_NATIVE || dependency === 'react-native') {",
  ),
);

const scrollProps = 'ReactCommon/react/renderer/components/scrollview/BaseScrollViewProps';
patchFile(`${scrollProps}.h`, (source) =>
  insertBefore(source, '  Float scrollEventThrottle{};\n', '  bool actriumScrollToEndOnLayout{};\n'),
  true,
);

patchFile(`${scrollProps}.cpp`, (source) => {
  source = insertBefore(source, '      scrollEventThrottle(\n', [
    '      actriumScrollToEndOnLayout(',
    '          ReactNativeFeatureFlags::enableCppPropsIteratorSetter()',
    '              ? sourceProps.actriumScrollToEndOnLayout',
    '              : convertRawProp(',
    '                    context,',
    '                    rawProps,',
    '                    "actriumScrollToEndOnLayout",',
    '                    sourceProps.actriumScrollToEndOnLayout,',
    '                    false)),',
    '',
  ].join('\n'));
  return insertBefore(source, '    RAW_SET_PROP_SWITCH_CASE_BASIC(scrollEventThrottle);\n',
    '    RAW_SET_PROP_SWITCH_CASE_BASIC(actriumScrollToEndOnLayout);\n');
}, true);

patchFile('React/Fabric/Mounting/ComponentViews/ScrollView/RCTScrollViewComponentView.mm', (source) => {
  const flexible =
    '    _containerView.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;';
  const fixed = [
    '    // Fabric sets the document size before laying out the viewport.',
    '    // Keep AppKit from adding the viewport size to the scrollable content.',
    '    _containerView.autoresizingMask = NSViewNotSizable;',
  ].join('\n');

  // macOS delivers NSClipView bounds changes through RCTUIScrollViewDelegate.
  // Fabric needs the same callback as iOS to update the shadow tree's contentOffset.
  const register = '    [self.scrollViewDelegateSplitter addDelegate:self];';
  const edits = [
    [flexible, fixed],
    ['#if !TARGET_OS_OSX // [macOS]\n    UIScrollViewDelegate,\n#endif // [macOS]', '    RCTUIScrollViewDelegate,'],
    [`#if !TARGET_OS_OSX // [macOS]\n${register}\n#endif // [macOS]\n#if TARGET_OS_IOS`, `${register}\n#if TARGET_OS_IOS`],
  ];
  for (const [before, after] of edits) {
    const segments = source.split(before);
    const unpatched = segments.length - 1;
    // The replacement can be contained inside its guarded original.
    const patched = segments.reduce((count, segment) => count + segment.split(after).length - 1, 0);
    if (unpatched === 1 && patched === 0) {
      source = source.replace(before, after);
    } else if (unpatched !== 0 || patched !== 1) {
      throw new Error(`Unrecognized macOS Fabric ScrollView source while applying:\n${after}`);
    }
  }
  return patchPreviewParagraphs(patchHistoryRows(patchNativeEndFollowing(source)));
});

function patchPreviewParagraphs(source) {
  const methods = fs.readFileSync(path.join(__dirname, 'preview-paragraphs.inc'), 'utf8');
  const end = '- (void)_remountChildrenIfNeeded\n';
  const start = source.indexOf('// Index only the preview subtree.');
  if (start !== -1) {
    const stop = source.indexOf(end, start);
    if (stop === -1) throw new Error('Missing scroll callback after preview paragraph patch');
    source = source.slice(0, start) + source.slice(stop);
  }
  source = insertBefore(source, end, methods + '\n');
  source = insertBefore(source, 'using namespace facebook::react;\n', [
    '#import <React/RCTParagraphComponentView.h>',
    '@interface RCTParagraphComponentView (ActriumPreview)',
    '- (void)actriumDeferPreviewImage:(BOOL)deferred;',
    '@end',
    '',
  ].join('\n'));
  source = insertBefore(source, '  CGPoint _contentOffsetWhenClipped;\n', [
    '  NSMutableDictionary<NSNumber *, NSMutableArray<RCTParagraphComponentView *> *> *_previewPages;',
    '  NSMutableSet<RCTParagraphComponentView *> *_previewActive;',
    '  NSMutableSet<NSNumber *> *_previewTags;',
    '  NSRect _previewWindow;',
    '',
  ].join('\n'));
  source = insertBefore(source, '  [self _adjustForMaintainVisibleContentPosition];\n',
    '  [self _mountPreview:transaction];\n');
  source = insertBefore(source, '  [super prepareForRecycle];\n',
    '  if (_previewPages) [self _resetPreviewWindow];\n');
  return insertBefore(source, '  _contentOffsetWhenClipped = contentOffset;\n',
    '  if (_previewPages) [self _updatePreviewWindow];\n');
}

function patchNativeEndFollowing(source) {
  source = insertBefore(source, '- (void)updateLayoutMetrics:(const LayoutMetrics &)layoutMetrics\n', [
    '#if TARGET_OS_OSX',
    '- (BOOL)_actriumShouldFollowEnd',
    '{',
    '  const auto &props = static_cast<const ScrollViewProps &>(*_props);',
    '  NSClipView *clip = _scrollView.contentView;',
    '  if (!props.actriumScrollToEndOnLayout || !props.scrollEnabled || props.horizontal || NSHeight(clip.bounds) <= 0) {',
    '    return NO;',
    '  }',
    '  const CGFloat remaining = NSMaxY(clip.documentRect) - NSMaxY(clip.bounds);',
    '  return remaining < 40.0;',
    '}',
    '',
    '- (void)_actriumFollowEnd',
    '{',
    '  NSClipView *clip = _scrollView.contentView;',
    '  NSRect bounds = clip.bounds;',
    '  bounds.origin.y = NSMaxY(clip.documentRect) - NSHeight(bounds);',
    '  NSPoint offset = [clip constrainBoundsRect:bounds].origin;',
    '  if (!NSEqualPoints(clip.bounds.origin, offset)) {',
    '    [clip scrollToPoint:offset];',
    '    [_scrollView reflectScrolledClipView:clip];',
    '  }',
    '}',
    '#endif',
    '',
    '',
  ].join('\n'));
  return patchNativeEndFollowingLayout(patchNativeEndFollowingContent(source));
}

function patchNativeEndFollowingContent(source) {
  source = insertBefore(source, '  _contentSize = contentSize;\n',
    '#if TARGET_OS_OSX\n  const BOOL followEnd = oldState && [self _actriumShouldFollowEnd];\n#endif\n');
  const end = '  [self _preserveContentOffsetIfNeededWithBlock:^{\n    self->_scrollView.contentSize = contentSize;\n  }];\n';
  const layout = [
    '#if TARGET_OS_OSX',
    '  if (followEnd) {',
    '    [self _actriumFollowEnd];',
    '  }',
    '#endif',
    '',
  ].join('\n');
  return replaceRequired(source, `${end}}\n`, `${end}${layout}}\n`);
}

function patchNativeEndFollowingLayout(source) {
  const update = '  [super updateLayoutMetrics:layoutMetrics oldLayoutMetrics:oldLayoutMetrics];\n';
  const before = [
    '#if TARGET_OS_OSX',
    '  const BOOL followEnd = oldLayoutMetrics.frame.size.height != layoutMetrics.frame.size.height &&',
    '      [self _actriumShouldFollowEnd];',
    '#endif',
    '',
  ].join('\n');
  const after = '#if TARGET_OS_OSX\n  if (followEnd) {\n    [self _actriumFollowEnd];\n  }\n#endif\n';
  return replaceRequired(source, update, `${before}${update}${after}`);
}

const aliasPath = path.join(
  packageRoot,
  'src',
  'private',
  'inspector',
  'getInspectorDataForViewAtPoint.js',
);
const sourcePath = path.join(
  packageRoot,
  'src',
  'private',
  'devsupport',
  'devmenu',
  'elementinspector',
  'getInspectorDataForViewAtPoint.js',
);

if (fs.existsSync(sourcePath)) {
  fs.mkdirSync(path.dirname(aliasPath), { recursive: true });
  fs.writeFileSync(
    aliasPath,
    "export {default} from '../devsupport/devmenu/elementinspector/getInspectorDataForViewAtPoint';\n",
  );
}

// AppKit image views and controls do not implement Fabric's recursive clipping
// protocol. A history cell exposes one child, so only attach that child.
patchFile('React/Fabric/Mounting/ComponentViews/View/RCTViewComponentView.mm', source => {
  const previous = '      if (!CGRectIntersectsRect(visible, child.frame)) {';
  const buffered = [
    '      // Mount two screens ahead and keep one extra screen on reversal.',
    '      CGFloat margin = CGRectGetHeight(visible) * (child.superview ? 3 : 2);',
    '      if (!CGRectIntersectsRect(CGRectInset(visible, 0, -margin), child.frame)) {',
  ].join('\n');
  // Upgrade the existing row patch before checking the full insertion.
  if (source.includes(previous)) source = replaceRequired(source, previous, buffered);
  return insertBefore(source, '  if (!_removeClippedSubviews) {\n', [
    '#if TARGET_OS_OSX',
    '  if (_props->nativeId == "keel-history-row") {',
    '    if (!_removeClippedSubviews) return;',
    '    CGRect visible = [clipView convertRect:clipRect toView:self];',
    '    for (RCTUIView *child in _reactSubviews) {',
    buffered,
    '        NSResponder *focus = self.window.firstResponder;',
    '        if ([focus isKindOfClass:NSView.class] && [(NSView *)focus isDescendantOf:child]) continue;',
    '        if (child.superview) [child removeFromSuperview];',
    '      } else if (!child.superview) {',
    '        [self.currentContainerView addSubview:child];',
    '      }',
    '    }',
    '    return;',
    '  }',
    '#endif',
    '',
  ].join('\n'));
}, true);

function patchHistoryRows(source) {
  // History always scrolls vertically, even if a diagram overflows horizontally.
  const scrollEnd = '- (void)scrollToEnd:(BOOL)animated\n{\n  BOOL isHorizontal = ';
  source = replaceRequired(source, scrollEnd + '_scrollView.contentSize.width > self.frame.size.width;',
    scrollEnd + '_props->nativeId != "keel-history" && _scrollView.contentSize.width > self.frame.size.width;');
  source = insertBefore(source, '  CGRect _prevFirstVisibleFrame;\n', '  NSInteger _actriumAnchorTag;\n');
  // Older installs expanded the viewport here before handing it to each row.
  source = source.replace('  rect = NSInsetRect(rect, 0, -NSHeight(rect) / 2);\n', '');
  const clip = [
    '#if TARGET_OS_OSX',
    '  if (_props->nativeId != "keel-history" || !_contentView) return;',
    '  NSRect rect = [_contentView convertRect:_scrollView.documentVisibleRect fromView:_scrollView.documentView];',
    '  for (RCTViewComponentView *row in _contentView.subviews) {',
    '    if (![row isKindOfClass:RCTViewComponentView.class]) continue;',
    '    auto props = [row props];',
    '    if (props && props->nativeId == "keel-history-row") {',
    '      [row updateClippedSubviewsWithClipRect:rect relativeToView:_contentView];',
    '    }',
    '  }',
    '#endif',
    '',
  ].join('\n');
  source = replaceRequired(source, '- (void)_remountChildren\n{\n', '- (void)_remountChildren\n{\n' + clip);
  return patchHistoryAnchor(source);
}

function patchHistoryAnchor(source) {
  // A partially visible row may still be growing. Prefer the top edge of
  // the next visible row, whose screen position should survive that growth.
  source = insertBefore(source, '  int minIdx = props.maintainVisibleContentPosition.value().minIndexForVisible;\n', [
    '#if TARGET_OS_OSX',
    '  if (_props->nativeId == "keel-history") {',
    '    _firstVisibleView = nil;',
    '    NSRect visible = _scrollView.documentVisibleRect;',
    '    for (RCTPlatformView *row in _contentView.subviews) {',
    '      if (!NSIntersectsRect(row.frame, visible) || ![row isKindOfClass:RCTViewComponentView.class]) continue;',
    '      auto rowProps = [(RCTViewComponentView *)row props];',
    '      if (!rowProps || rowProps->nativeId != "keel-history-row") continue;',
    '      _actriumAnchorTag = row.tag;',
    '      _firstVisibleView = row;',
    '      _prevFirstVisibleFrame = row.frame;',
    '      if (NSMinY(row.frame) >= NSMinY(visible)) break;',
    '    }',
    '    return;',
    '  }',
    '#endif',
    '',
  ].join('\n'));
  return insertBefore(source, '  std::optional<int> autoscrollThreshold = props.maintainVisibleContentPosition.value().autoscrollToTopThreshold;\n', [
    '#if TARGET_OS_OSX',
    '  if (_props->nativeId == "keel-history") {',
    '    NSView *anchor = _firstVisibleView;',
    '    _firstVisibleView = nil;',
    '    if (!anchor || anchor.superview != _contentView || anchor.tag != _actriumAnchorTag) return;',
    '    CGFloat delta = NSMinY(anchor.frame) - NSMinY(_prevFirstVisibleFrame);',
    '    if (fabs(delta) > 0.5) {',
    '      NSClipView *clip = _scrollView.contentView;',
    '      NSRect bounds = clip.bounds;',
    '      bounds.origin.y += delta;',
    '      [self _forceDispatchNextScrollEvent];',
    '      [clip scrollToPoint:[clip constrainBoundsRect:bounds].origin];',
    '      [_scrollView reflectScrolledClipView:clip];',
    '    }',
    '    return;',
    '  }',
    '#endif',
    '',
  ].join('\n'));
}

patchFile('React/Fabric/Mounting/ComponentViews/View/RCTViewComponentView.mm', source => {
  // Recycled shells keep their old props but lose the active clipping flag.
  source = replaceRequired(source, 'if (oldViewProps.removeClippedSubviews != newViewProps.removeClippedSubviews) {',
    'if (oldViewProps.removeClippedSubviews != newViewProps.removeClippedSubviews ||\n' +
    '        (newViewProps.nativeId == "keel-history-row" && _removeClippedSubviews != newViewProps.removeClippedSubviews)) {');
  // Returning to a short branch disables clipping. Restore its detached child
  // before Fabric resumes normal subview management.
  return insertBefore(source, '      _removeClippedSubviews = newViewProps.removeClippedSubviews;\n', [
    '      if (newViewProps.nativeId == "keel-history-row" && _removeClippedSubviews && !newViewProps.removeClippedSubviews) {',
    '        for (RCTUIView *child in _reactSubviews) {',
    '          if (!child.superview) [self.currentContainerView addSubview:child];',
    '        }',
    '        [_reactSubviews removeAllObjects];',
    '      }',
    '',
  ].join('\n'));
}, true);
