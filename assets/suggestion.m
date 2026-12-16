#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface SSSuggestionButton : NSButton
@property(nonatomic,strong) NSTrackingArea *tracking;
@property(nonatomic) BOOL hovered;
@end

@implementation SSSuggestionButton
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)acceptsFirstResponder { return NO; }
- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (self.tracking) [self removeTrackingArea:self.tracking];
    self.tracking = [[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect
        owner:self userInfo:nil];
    [self addTrackingArea:self.tracking];
}
- (void)mouseEntered:(NSEvent *)event { self.hovered = YES; self.needsDisplay = YES; }
- (void)mouseExited:(NSEvent *)event { self.hovered = NO; self.needsDisplay = YES; }
- (void)drawRect:(NSRect)dirty {
    if (self.hovered || self.highlighted) {
        [NSColor.systemBlueColor setFill];
        if (@available(macOS 10.14, *)) [NSColor.selectedContentBackgroundColor setFill];
        [[NSBezierPath bezierPathWithRoundedRect:self.bounds xRadius:6 yRadius:6] fill];
    }
    NSColor *color = (self.hovered || self.highlighted) ? NSColor.selectedMenuItemTextColor : NSColor.labelColor;
    NSDictionary *attrs = @{NSFontAttributeName:self.font, NSForegroundColorAttributeName:color};
    CGFloat h = [self.title sizeWithAttributes:attrs].height;
    [self.title drawAtPoint:NSMakePoint(8, floor((self.bounds.size.height-h)/2)) withAttributes:attrs];
}
@end

// Keep the window itself transparent. Only the backdrop is translucent;
// buttons and labels stay at full contrast above it.
@interface SSBackdrop : NSVisualEffectView
@end
@implementation SSBackdrop
- (BOOL)isOpaque { return NO; }
- (NSView *)hitTest:(NSPoint)point { return nil; }
- (void)setFrameSize:(NSSize)size {
    [super setFrameSize:size];
    if (size.width < 1 || size.height < 1) return;
    self.maskImage = [NSImage imageWithSize:size flipped:NO drawingHandler:^BOOL(NSRect rect) {
        [NSColor.blackColor setFill];
        [[NSBezierPath bezierPathWithRoundedRect:rect xRadius:11 yRadius:11] fill];
        return YES;
    }];
}
@end

void ss_style_panel(NSPanel *panel) {
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    NSView *root = [[NSView alloc] initWithFrame:panel.contentView.bounds];
    root.wantsLayer = YES;
    root.layer.backgroundColor = NSColor.clearColor.CGColor;
    root.layer.cornerRadius = 11;
    root.layer.masksToBounds = YES;
    panel.contentView = root;
    SSBackdrop *glass = [[SSBackdrop alloc] initWithFrame:NSZeroRect];
    glass.material = NSVisualEffectMaterialMenu;
    glass.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    glass.state = NSVisualEffectStateActive;
    glass.alphaValue = 1.0;
    glass.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [glass setFrameSize:root.bounds.size];
    [root addSubview:glass];
}

// AX uses top-down coordinates relative to the primary screen. AppKit's
// visibleFrame excludes the Dock and menu bar on the actual target screen.
bool ss_visible_area(double x, double y, double *flip, NSRect *area) {
    NSArray<NSScreen *> *screens = NSScreen.screens;
    *flip = NSMaxY(screens.firstObject.frame);
    NSPoint pt = NSMakePoint(x, *flip-y);
    for (NSScreen *screen in screens) {
        if (!NSPointInRect(pt, screen.frame)) continue;
        NSRect r = screen.visibleFrame;
        r.origin.y = *flip - NSMaxY(r);
        *area = r;
        return YES;
    }
    return NO;
}
double ss_label_width(NSString *label) {
    return ceil([label sizeWithAttributes:@{NSFontAttributeName:[NSFont systemFontOfSize:13]}].width) + 18;
}
bool ss_inside_panel(NSPanel *panel) {
    return panel.visible && NSPointInRect(NSEvent.mouseLocation, panel.frame);
}
