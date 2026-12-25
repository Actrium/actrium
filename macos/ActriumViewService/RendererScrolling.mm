#import "RendererScrolling.h"

#import <React/RCTUIKit.h>
#import <React/RCTScrollViewComponentView.h>

BOOL ActriumRendererTracksHover(NSView *view)
{
    using namespace facebook::react;
    if (![view isKindOfClass:RCTViewComponentView.class]) return NO;
    auto props = std::static_pointer_cast<const ViewProps>([(RCTViewComponentView *)view props]);
    return props && (props->hostPlatformEvents[HostPlatformViewEvents::Offset::MouseEnter] ||
                     props->hostPlatformEvents[HostPlatformViewEvents::Offset::MouseLeave]);
}

NSString *ActriumRendererCursorForHitView(NSView *hitView)
{
    using namespace facebook::react;
    BOOL isText = NO;
    for (NSView *view = hitView; view; view = view.superview) {
        if ([view isKindOfClass:NSTextView.class]) isText = YES;
        if (![view isKindOfClass:RCTViewComponentView.class]) continue;
        auto props = std::static_pointer_cast<const ViewProps>([(RCTViewComponentView *)view props]);
        if (!props || props->cursor == Cursor::Auto) continue;
        if (props->cursor == Cursor::Pointer) return @"pointer";
        if (props->cursor == Cursor::Text) return @"text";
        return @"default";
    }
    return isText ? @"text" : @"default";
}

static BOOL hasScrollRange(NSScrollView *scroll, BOOL horizontal)
{
    NSClipView *clip = scroll.contentView;
    // Fabric measures content against the full viewport. A legacy scrollbar
    // shrinks the clip view without adding content on the other axis.
    NSRect viewport = [scroll isKindOfClass:RCTUIScrollView.class] ? scroll.bounds : clip.bounds;
    return horizontal ? NSWidth(clip.documentRect) > NSWidth(viewport)
                      : NSHeight(clip.documentRect) > NSHeight(viewport);
}

static NSScrollView *scrollViewForHit(NSView *hitView, NSPoint delta = NSZeroPoint)
{
    NSScrollView *nearest = nil;
    const BOOL horizontal = fabs(delta.x) > fabs(delta.y);
    for (NSView *view = hitView; view != nil; view = view.superview) {
        NSScrollView *candidate = nil;
        if ([view isKindOfClass:NSScrollView.class]) {
            candidate = (NSScrollView *)view;
        } else if ([view isKindOfClass:RCTScrollViewComponentView.class]) {
            // Fabric can hit the component itself over padding. Its native
            // scroll view is a child, so the ancestor walk alone misses it.
            candidate = ((RCTScrollViewComponentView *)view).scrollView;
        }
        if (!candidate || candidate == nearest) continue;
        if ([candidate isKindOfClass:RCTUIScrollView.class] && !((RCTUIScrollView *)candidate).isScrollEnabled) continue;
        if (NSEqualPoints(delta, NSZeroPoint)) return candidate;
        if (!nearest) nearest = candidate;

        // Route wheel input by its dominant axis. A list at its edge still owns that axis.
        if (hasScrollRange(candidate, horizontal)) return candidate;
    }
    // Keep the original target when no ancestor supports the dominant axis.
    return nearest;
}

static BOOL scrollerContainsPoint(NSScroller *scroller, NSPoint location)
{
    return scroller.isEnabled && !scroller.isHiddenOrHasHiddenAncestor && scroller.alphaValue > 0.01 &&
        [scroller testPart:location] != NSScrollerNoPart;
}

NSScroller *ActriumRendererScrollerForHitView(NSView *hitView, NSPoint location)
{
    // Fabric tests the scroll document's children and can return their parent
    // over the native track. Check the scrollers of that same scroll view.
    NSScrollView *scroll = scrollViewForHit(hitView);
    if (scrollerContainsPoint(scroll.verticalScroller, location)) return scroll.verticalScroller;
    if (scrollerContainsPoint(scroll.horizontalScroller, location)) return scroll.horizontalScroller;
    return nil;
}

BOOL ActriumRendererCanExtendScroll(NSView *hitView, NSPoint location, NSPoint delta)
{
    NSScrollView *scroll = scrollViewForHit(hitView, delta);
    NSClipView *clip = scroll.contentView;
    if (![scroll isKindOfClass:RCTUIScrollView.class] || ![hitView isDescendantOf:scroll.documentView]) return NO;

    // Look up the next target in document coordinates before moving the clip.
    // Outside the current viewport a clipped child may not be attached yet.
    NSPoint projected = [clip convertPoint:location fromView:nil];
    projected.x -= delta.x;
    projected.y -= delta.y;
    if (!NSPointInRect(projected, clip.bounds)) return NO;
    NSRect next = NSOffsetRect(clip.bounds, -delta.x, -delta.y);
    if (!NSEqualPoints([clip constrainBoundsRect:next].origin, next.origin)) return NO;
    NSView *hit = [scroll.documentView hitTest:projected];
    return hit && scrollViewForHit(hit, delta) == scroll;
}

BOOL ActriumScrollRendererContent(NSView *hitView, NSPoint delta)
{
    NSScrollView *scrollView = scrollViewForHit(hitView, delta);
    if (scrollView == nil) {
        return NO;
    }

    // The renderer window is offscreen. Moving the clip view directly also
    // posts the bounds notification that feeds React Native's scroll delegate.
    NSClipView *clip = scrollView.contentView;
    NSRect bounds = clip.bounds;
    bounds.origin.x -= delta.x;
    bounds.origin.y -= delta.y;
    NSPoint target = [clip constrainBoundsRect:bounds].origin;
    if (NSEqualPoints(target, clip.bounds.origin)) return NO;
    [clip scrollToPoint:target];
    [scrollView reflectScrolledClipView:clip];
    return YES;
}

BOOL ActriumSendEditingAction(SEL action, NSResponder *target)
{
    @try {
        return [NSApp sendAction:action to:target from:nil];
    } @catch (NSException *exception) {
        NSLog(@"Actrium: editing action %@ on %@ threw %@",
              NSStringFromSelector(action), target, exception);
        return NO;
    }
}
