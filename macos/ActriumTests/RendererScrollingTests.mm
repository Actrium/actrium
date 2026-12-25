#import <XCTest/XCTest.h>
#import <React/RCTParagraphComponentView.h>
#import <react/renderer/components/text/ParagraphShadowNode.h>
#import <React/RCTScrollViewComponentView.h>
#import <react/renderer/components/scrollview/ScrollViewShadowNode.h>

#import "../ActriumViewService/RendererScrolling.h"

using namespace facebook::react;

// Observe the callback Fabric uses to publish contentOffset to its shadow tree.
@interface RCTScrollViewComponentView (ScrollDelegate) <RCTUIScrollViewDelegate>
@end

@interface OffsetRecordingScrollView : RCTScrollViewComponentView
@property (nonatomic) CGPoint reportedOffset;
@end

@implementation OffsetRecordingScrollView
- (void)scrollViewDidScroll:(RCTUIScrollView *)scrollView
{
    [super scrollViewDidScroll:scrollView];
    self.reportedOffset = scrollView.contentOffset;
}
@end

@interface RendererScrollingTests : XCTestCase
@end

@implementation RendererScrollingTests

- (void)testRemoteCursorFollowsTheNearestExplicitFabricStyle
{
    RCTViewComponentView *text = [[RCTViewComponentView alloc] initWithFrame:NSZeroRect];
    auto props = std::make_shared<ViewProps>();
    props->cursor = Cursor::Text;
    [text updateProps:props oldProps:[text props]];
    NSView *child = [NSView new];
    [text addSubview:child];
    XCTAssertEqualObjects(ActriumRendererCursorForHitView(child), @"text");
    XCTAssertEqualObjects(ActriumRendererCursorForHitView([NSView new]), @"default");

    RCTViewComponentView *button = [[RCTViewComponentView alloc] initWithFrame:NSZeroRect];
    auto buttonProps = std::make_shared<ViewProps>();
    buttonProps->cursor = Cursor::Pointer;
    [button updateProps:buttonProps oldProps:[button props]];
    [text addSubview:button];
    NSTextView *label = [NSTextView new];
    [button addSubview:label];
    XCTAssertEqualObjects(ActriumRendererCursorForHitView(label), @"pointer");
    XCTAssertEqualObjects(ActriumRendererCursorForHitView([NSTextView new]), @"text");
}

- (void)layOutList:(RCTScrollViewComponentView *)list
{
    [self layOutList:list contentSize:facebook::react::Size{300, 600}];
}

- (RCTViewComponentView *)layOutList:(RCTScrollViewComponentView *)list contentSize:(facebook::react::Size)size
{
    auto data = std::make_shared<ScrollViewState>();
    data->contentBoundingRect = {{0, 0}, size};
    auto state = std::make_shared<ScrollViewShadowNode::ConcreteState>(data, ShadowNodeFamily::Weak{});

    // Match Fabric's insert order. The content state arrives before the viewport layout.
    [list updateState:state oldState:nullptr];
    LayoutMetrics layout = {};
    layout.frame = {{0, 0}, {300, 300}};
    [list updateLayoutMetrics:layout oldLayoutMetrics:EmptyLayoutMetrics];
    NSRect frame = NSMakeRect(16, 16, size.width - 32, size.height - 32);
    RCTViewComponentView *content = [[RCTViewComponentView alloc] initWithFrame:frame];
    [list mountChildComponentView:content index:0];
    return content;
}

- (NSWindow *)mountList:(RCTScrollViewComponentView *)list
{
    [self layOutList:list];
    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(-100000, -100000, 300, 300)
        styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    [window.contentView addSubview:list];
    [window orderOut:nil];
    [window.contentView layoutSubtreeIfNeeded];
    return window;
}

- (void)testScrollPublishesTheOffsetUsedToLocateTextUnderTheMouse
{
    OffsetRecordingScrollView *list = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    NSPoint pointer = NSMakePoint(40, 100);
    NSView *document = list.scrollView.documentView;
    for (NSNumber *delta in @[@0, @(-120), @45]) {
        XCTAssertEqual(ActriumScrollRendererContent(list, NSMakePoint(0, delta.doubleValue)), delta.doubleValue != 0);
        NSPoint nativePoint = [document convertPoint:pointer fromView:list];
        XCTAssertEqualWithAccuracy(pointer.y + list.reportedOffset.y, nativePoint.y, 0.01);
    }
    [window close];
}

- (void)testWheelSkipsClampedMovesAndAcceptsReversal
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    XCTAssertFalse(ActriumScrollRendererContent(list, NSMakePoint(0, 40)));
    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, -400)));
    XCTAssertFalse(ActriumScrollRendererContent(list, NSMakePoint(0, -40)));
    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, 10)));
    XCTAssertEqual(NSMinY(list.scrollView.contentView.bounds), 290);
    [window close];
}

- (void)testHistoryPreloadsWithinTwoScreensAndRetainsUntilThreeInBothDirections
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    auto props = std::make_shared<ScrollViewProps>();
    props->nativeId = "keel-history";
    [list updateProps:props oldProps:[list props]];
    RCTViewComponentView *content = [self layOutList:list contentSize:facebook::react::Size{300, 3000}];
    RCTViewComponentView *row = [[RCTViewComponentView alloc] initWithFrame:NSMakeRect(0, 1484, 268, 100)];
    auto rowProps = std::make_shared<ViewProps>();
    rowProps->nativeId = "keel-history-row";
    rowProps->removeClippedSubviews = true;
    [row updateProps:rowProps oldProps:[row props]];
    RCTViewComponentView *child = [[RCTViewComponentView alloc] initWithFrame:row.bounds];
    [row mountChildComponentView:child index:0];
    [content mountChildComponentView:row index:0];

    // The viewport is 300 points tall. Check the same gap on approach and retreat.
    auto check = [&](CGFloat offset, BOOL attached) {
        CGFloat delta = list.scrollView.contentView.bounds.origin.y - offset;
        XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, delta)));
        XCTAssertEqual(child.superview != nil, attached, @"offset %.0f", offset);
    };
    check(550, NO);
    check(650, YES);
    check(550, YES);
    check(350, YES);
    check(250, NO);
    check(1500, YES);
    check(2450, YES);
    check(2550, NO);
    check(2250, NO);
    check(2150, YES);
}

- (void)checkParagraphBacking:(NSView *)text
{
    id themed = text.layer.contents;
    [text viewDidChangeBackingProperties];
    [text updateLayer];
    XCTAssertEqual(themed, text.layer.contents);
    text.layer.contentsScale *= 2;
    [text viewDidChangeBackingProperties];
    [text updateLayer];
    XCTAssertNotEqual(themed, text.layer.contents);

    NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(-100000, -100000, 300, 300)
        styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    window.releasedWhenClosed = NO;
    NSView *row = text.superview;
    [window.contentView addSubview:row];
    [text updateLayer];
    id attached = text.layer.contents;
    XCTAssertNotNil(attached);
    [row removeFromSuperview];
    [window.contentView addSubview:row];
    [text updateLayer];
    XCTAssertEqual(attached, text.layer.contents);
    [row removeFromSuperview];
    [window close];
}

- (void)testParagraphReusesRenderedContentsUntilTextOrSizeChanges
{
    RCTParagraphComponentView *paragraph = [[RCTParagraphComponentView alloc] initWithFrame:NSZeroRect];
    auto manager = std::make_shared<TextLayoutManager>(std::make_shared<ContextContainer>());
    auto setText = [&](const char *text) {
        auto data = std::make_shared<ParagraphState>();
        data->layoutManager = manager;
        AttributedString::Fragment fragment;
        fragment.string = text;
        fragment.textAttributes = TextAttributes::defaultTextAttributes();
        data->attributedString.appendFragment(std::move(fragment));
        auto state = std::make_shared<ParagraphShadowNode::ConcreteState>(data, ShadowNodeFamily::Weak{});
        [paragraph updateState:state oldState:nullptr];
    };
    LayoutMetrics metrics = {};
    metrics.frame = {{0, 0}, {200, 40}};
    [paragraph updateLayoutMetrics:metrics oldLayoutMetrics:EmptyLayoutMetrics];
    NSView *text = paragraph.contentView;
    text.wantsLayer = YES;
    text.frame = NSMakeRect(0, 0, 200, 40);
    setText("First paragraph");
    XCTAssertTrue(text.wantsUpdateLayer);
    [text updateLayer];
    id first = text.layer.contents;
    XCTAssertNotNil(first);
    [text updateLayer];
    XCTAssertEqual(first, text.layer.contents);
    setText("Changed paragraph");
    [text updateLayer];
    id changed = text.layer.contents;
    XCTAssertNotNil(changed);
    XCTAssertNotEqual(first, changed);
    text.frame = NSMakeRect(0, 0, 160, 40);
    [text updateLayer];
    XCTAssertNotEqual(changed, text.layer.contents);
    id resized = text.layer.contents;
    [text viewDidChangeEffectiveAppearance];
    [text updateLayer];
    XCTAssertNotEqual(resized, text.layer.contents);
    [self checkParagraphBacking:text];
    text.frame = NSMakeRect(0, 0, 2048, 4096);
    XCTAssertFalse(text.wantsUpdateLayer);
    [paragraph prepareForRecycle];
    XCTAssertNil(text.layer.contents);
}

- (void)testNestedScrollingPublishesBothOffsetsForTheSameMousePosition
{
    OffsetRecordingScrollView *outer = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:outer];
    OffsetRecordingScrollView *inner = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    [self layOutList:inner];
    [outer mountChildComponentView:inner index:1];
    [window.contentView layoutSubtreeIfNeeded];
    NSPoint pointer = NSMakePoint(40, 50);
    NSView *document = inner.scrollView.documentView;
    NSPoint before = [document convertPoint:pointer fromView:outer];
    XCTAssertTrue(ActriumScrollRendererContent(outer, NSMakePoint(0, -90)));
    XCTAssertTrue(ActriumScrollRendererContent(inner, NSMakePoint(0, -55)));
    NSPoint after = [document convertPoint:pointer fromView:outer];
    XCTAssertEqualWithAccuracy(after.y - before.y, 145, 0.01);
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 90, 0.01);
    XCTAssertEqualWithAccuracy(inner.reportedOffset.y, 55, 0.01);
    [window close];
}

- (void)testVerticalWheelOverHorizontalContentScrollsOnlyTheOuterList
{
    OffsetRecordingScrollView *outer = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:outer];
    OffsetRecordingScrollView *row = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    auto props = std::make_shared<ScrollViewProps>();
    props->horizontal = true;
    [row updateProps:props oldProps:[row props]];
    [self layOutList:row contentSize:facebook::react::Size{600, 300}];
    [outer mountChildComponentView:row index:1];
    [window.contentView layoutSubtreeIfNeeded];

    NSView *content = [outer hitTest:NSMakePoint(40, 100)];
    XCTAssertTrue([content isDescendantOf:row.scrollView.documentView]);
    XCTAssertTrue(ActriumScrollRendererContent(content, NSMakePoint(0, -90)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 90, 0.01);
    XCTAssertTrue(ActriumScrollRendererContent(row, NSMakePoint(-2, 30)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 60, 0.01);
    XCTAssertEqualWithAccuracy(row.reportedOffset.x, 0, 0.01);

    XCTAssertTrue(ActriumScrollRendererContent(content, NSMakePoint(-50, -2)));
    XCTAssertEqualWithAccuracy(row.reportedOffset.x, 50, 0.01);
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 60, 0.01);

    row.scrollView.scrollerStyle = NSScrollerStyleLegacy;
    row.scrollView.hasHorizontalScroller = YES;
    [row.scrollView tile];
    XCTAssertTrue(ActriumScrollRendererContent(content, NSMakePoint(0, 30)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 30, 0.01);
    XCTAssertEqualWithAccuracy(row.reportedOffset.x, 50, 0.01);
    XCTAssertEqualWithAccuracy(row.reportedOffset.y, 0, 0.01);
    [window close];
}

- (void)testWheelOverContentThatFitsItsViewport
{
    OffsetRecordingScrollView *outer = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:outer];
    RCTScrollViewComponentView *inner = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    [self layOutList:inner contentSize:facebook::react::Size{300, 300}];
    [outer mountChildComponentView:inner index:1];
    [window.contentView layoutSubtreeIfNeeded];
    XCTAssertTrue(ActriumScrollRendererContent(inner, NSMakePoint(0, -30)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 30, 0.01);
    XCTAssertFalse(ActriumScrollRendererContent(inner, NSMakePoint(-30, -2)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 30, 0.01);
    [window close];
}

- (void)testSameAxisScrollStaysInTheInnerListAtItsBoundary
{
    OffsetRecordingScrollView *outer = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:outer];
    OffsetRecordingScrollView *inner = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    [self layOutList:inner];
    [outer mountChildComponentView:inner index:1];
    [window.contentView layoutSubtreeIfNeeded];
    XCTAssertTrue(ActriumScrollRendererContent(inner, NSMakePoint(0, -300)));
    XCTAssertFalse(ActriumScrollRendererContent(inner, NSMakePoint(0, -50)));
    XCTAssertEqualWithAccuracy(inner.reportedOffset.y, 300, 0.01);
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 0, 0.01);

    inner.scrollView.scrollEnabled = NO;
    XCTAssertTrue(ActriumScrollRendererContent(inner, NSMakePoint(0, -50)));
    XCTAssertEqualWithAccuracy(outer.reportedOffset.y, 50, 0.01);
    outer.scrollView.scrollEnabled = NO;
    XCTAssertFalse(ActriumScrollRendererContent(inner, NSMakePoint(0, 50)));
    [window close];
}

- (void)testWheelBatchStopsWhenTheNextMoveWouldHitANestedScroller
{
    OffsetRecordingScrollView *outer = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:outer];
    OffsetRecordingScrollView *inner = [[OffsetRecordingScrollView alloc] initWithFrame:NSZeroRect];
    [self layOutList:inner];
    inner.frame = NSMakeRect(0, 150, 300, 300);
    [outer mountChildComponentView:inner index:1];
    [window.contentView layoutSubtreeIfNeeded];
    NSPoint point = [outer convertPoint:NSMakePoint(40, 60) toView:nil];
    NSView *hit = [outer hitTest:[outer.superview convertPoint:point fromView:nil]];
    XCTAssertFalse([hit isDescendantOf:inner]);
    XCTAssertTrue(ActriumRendererCanExtendScroll(hit, point, NSMakePoint(0, -25)));
    XCTAssertFalse(ActriumRendererCanExtendScroll(hit, point, NSMakePoint(0, -125)));
    XCTAssertFalse(ActriumRendererCanExtendScroll(hit, point, NSMakePoint(0, -400)));
    XCTAssertEqual(outer.reportedOffset.y, 0);
    [window close];
}

- (void)testFirstLayoutStopsAtTheContentBottomWithoutResizing
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    NSClipView *clip = list.scrollView.contentView;
    NSView *hit = [list hitTest:NSMakePoint(40, 100)];
    XCTAssertNotNil(hit);
    XCTAssertTrue(ActriumScrollRendererContent(hit, NSMakePoint(0, -1000)));
    XCTAssertEqual(NSMinY(clip.bounds), 300);
    XCTAssertEqual(NSMaxY(clip.bounds), 600);
    [window close];
}

- (void)testRendererWheelScrollUpdatesTheNativeScroller
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    NSScrollView *scroll = list.scrollView;
    scroll.scrollerStyle = NSScrollerStyleLegacy;
    scroll.hasVerticalScroller = YES;
    [scroll tile];
    [scroll reflectScrolledClipView:scroll.contentView];

    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, -150)));
    XCTAssertEqualWithAccuracy(scroll.verticalScroller.doubleValue, 0.5, 0.01);
    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, 75)));
    XCTAssertEqualWithAccuracy(scroll.verticalScroller.doubleValue, 0.25, 0.01);
    [window close];
}

- (void)testFabricHitCanFindTheNativeScrollbarTrack
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    NSScrollView *scroll = list.scrollView;
    scroll.scrollerStyle = NSScrollerStyleLegacy;
    scroll.hasVerticalScroller = YES;
    [scroll tile];
    [scroll reflectScrolledClipView:scroll.contentView];
    NSScroller *scroller = scroll.verticalScroller;
    NSRect knob = [scroller rectForPart:NSScrollerKnob];
    NSPoint point = [scroller convertPoint:NSMakePoint(NSMidX(knob), NSMidY(knob)) toView:nil];

    XCTAssertEqualObjects(ActriumRendererScrollerForHitView(list, point), scroller);
    XCTAssertNil(ActriumRendererScrollerForHitView(list, [list convertPoint:NSMakePoint(40, 100) toView:nil]));
    scroller.alphaValue = 0;
    XCTAssertNil(ActriumRendererScrollerForHitView(list, point));
    [window close];
}

- (void)testFollowingTracksNativeGrowthAndRespectsManualUpwardScroll
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    auto makeState = [](Float height) {
        auto data = std::make_shared<ScrollViewState>();
        data->contentBoundingRect = {{0, 0}, {300, height}};
        return std::make_shared<ScrollViewShadowNode::ConcreteState>(data, ShadowNodeFamily::Weak{});
    };
    auto props = std::make_shared<ScrollViewProps>();
    props->actriumScrollToEndOnLayout = true;
    [list updateProps:props oldProps:[list props]];
    auto state = makeState(600);
    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, -1000)));
    NSClipView *clip = list.scrollView.contentView;

    for (Float height : {640.0f, 780.0f, 830.0f}) {
        auto next = makeState(height);
        [list updateState:next oldState:state];
        XCTAssertEqualWithAccuracy(NSMaxY(clip.bounds), height, 0.01);
        state = next;
    }
    XCTAssertTrue(ActriumScrollRendererContent(list, NSMakePoint(0, 110)));
    CGFloat readingOffset = NSMinY(clip.bounds);
    [list updateState:makeState(1000) oldState:state];
    XCTAssertEqualWithAccuracy(NSMinY(clip.bounds), readingOffset, 0.01);
    [window close];
}

- (void)testPaddingAcceptsScrollInBothDirections
{
    RCTScrollViewComponentView *list = [[RCTScrollViewComponentView alloc] initWithFrame:NSZeroRect];
    NSWindow *window = [self mountList:list];
    NSPoint padding = NSMakePoint(8, 100);
    NSClipView *clip = list.scrollView.contentView;
    NSView *hit = [list hitTest:padding];
    XCTAssertEqualObjects(hit, list);
    XCTAssertTrue(ActriumScrollRendererContent(hit, NSMakePoint(0, -100)));
    XCTAssertEqual(NSMinY(clip.bounds), 100);
    XCTAssertTrue(ActriumScrollRendererContent([list hitTest:padding], NSMakePoint(0, 100)));
    XCTAssertEqual(NSMinY(clip.bounds), 0);
    [window close];
}

@end
