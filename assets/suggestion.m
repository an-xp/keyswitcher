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

void ss_style_panel(NSPanel *panel) {
    panel.backgroundColor = NSColor.clearColor;
    NSVisualEffectView *glass = [[NSVisualEffectView alloc] initWithFrame:panel.contentView.bounds];
    glass.material = NSVisualEffectMaterialMenu;
    glass.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    glass.state = NSVisualEffectStateActive;
    glass.wantsLayer = YES;
    glass.layer.cornerRadius = 11;
    glass.layer.masksToBounds = YES;
    panel.contentView = glass;
}
double ss_label_width(NSString *label) {
    return ceil([label sizeWithAttributes:@{NSFontAttributeName:[NSFont systemFontOfSize:13]}].width) + 18;
}
bool ss_inside_panel(NSPanel *panel) {
    return panel.visible && NSPointInRect(NSEvent.mouseLocation, panel.frame);
}
