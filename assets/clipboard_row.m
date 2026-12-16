#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

@interface SSClipboardRow : NSView
@property(nonatomic,strong) NSButton *paste;
@property(nonatomic,strong) NSButton *trash;
@property(nonatomic,weak) NSMenuItem *entry;
@end

@implementation SSClipboardRow
- (void)mouseEntered:(NSEvent *)event {
    self.trash.hidden = NO;
    self.layer.backgroundColor = [NSColor.controlAccentColor colorWithAlphaComponent:0.18].CGColor;
}
- (void)mouseExited:(NSEvent *)event {
    self.trash.hidden = YES;
    self.layer.backgroundColor = nil;
}
- (void)viewDidMoveToWindow {
    [super viewDidMoveToWindow];
    if (!self.window) { self.trash.hidden=YES; self.layer.backgroundColor=nil; }
}
- (void)choose:(NSButton *)button {
    NSMenuItem *item = self.entry;
    if (!item.menu) return;
    SEL action = button == self.trash ? NSSelectorFromString(@"onDeleteClipboard:") : item.action;
    [item.menu cancelTracking];
    [NSApp sendAction:action to:item.target from:item];
}
@end

void ss_clipboard_row(NSMenuItem *item) {
    SSClipboardRow *row = [[SSClipboardRow alloc] initWithFrame:NSMakeRect(0,0,440,28)];
    row.entry = item;
    row.autoresizingMask = NSViewWidthSizable;
    row.wantsLayer = YES;
    row.layer.cornerRadius = 6;
    row.paste = [NSButton buttonWithTitle:item.title target:row action:@selector(choose:)];
    row.paste.frame = NSMakeRect(10,0,392,28);
    if(item.image){ row.frame=NSMakeRect(0,0,440,50); row.paste.frame=NSMakeRect(10,2,392,46); row.paste.image=item.image; row.paste.imagePosition=NSImageLeft; }
    row.paste.alignment = NSTextAlignmentLeft;
    row.paste.font = [NSFont menuFontOfSize:13];
    row.paste.lineBreakMode = NSLineBreakByTruncatingTail;
    row.paste.autoresizingMask = NSViewWidthSizable;
    row.paste.toolTip = item.toolTip;
    NSImage *icon = [NSImage imageWithSystemSymbolName:@"trash" accessibilityDescription:@"Удалить из истории"];
    row.trash = [NSButton buttonWithImage:icon target:row action:@selector(choose:)];
    row.trash.frame = NSMakeRect(405,item.image ? 12 : 1,30,26);
    row.trash.autoresizingMask = NSViewMinXMargin;
    row.trash.contentTintColor = NSColor.systemRedColor;
    row.trash.toolTip = @"Удалить из истории";
    row.trash.hidden = YES;
    for (NSButton *button in @[row.paste,row.trash]) {
        button.bordered = NO;
        [row addSubview:button];
    }
    [row addTrackingArea:[[NSTrackingArea alloc] initWithRect:NSZeroRect
        options:NSTrackingMouseEnteredAndExited|NSTrackingActiveAlways|NSTrackingInVisibleRect|NSTrackingEnabledDuringMouseDrag
        owner:row userInfo:nil]];
    item.view = row;
}
