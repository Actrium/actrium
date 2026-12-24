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
    auto data = std::make_shared<ScrollViewState>();
    data->contentBoundingRect = {{0, 0}, {300, 600}};
    auto state = std::make_shared<ScrollViewShadowNode::ConcreteState>(data, ShadowNodeFamily::Weak{});

    // Match Fabric's insert order. The content state arrives before the viewport layout.
    [list updateState:state oldState:nullptr];
    LayoutMetrics layout = {};
    layout.frame = {{0, 0}, {300, 300}};
    [list updateLayoutMetrics:layout oldLayoutMetrics:EmptyLayoutMetrics];
    RCTViewComponentView *content = [[RCTViewComponentView alloc] initWithFrame:NSMakeRect(16, 16, 268, 568)];
    [list mountChildComponentView:content index:0];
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
    id themed = text.layer.contents;
    [text viewDidChangeBackingProperties];
    [text updateLayer];
    XCTAssertNotEqual(themed, text.layer.contents);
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
