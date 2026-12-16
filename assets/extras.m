#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#import <ImageIO/ImageIO.h>
extern void ss_clipboard_row(NSMenuItem *);

@interface SSOptions : NSObject
@property(nonatomic,strong) NSTextField *words;
@property(nonatomic,weak) NSTextField *undoField;
@property(nonatomic,weak) NSButton *autoBox;
@property(nonatomic,weak) NSButton *historyBox;
@property(nonatomic,weak) NSButton *images;
@property(nonatomic,weak) NSTextField *historyKey;
@end
@implementation SSOptions
- (void)sync:(id)sender {
    self.undoField.enabled = self.autoBox.state == NSControlStateValueOn;
    self.historyKey.enabled = self.images.enabled = self.historyBox.state == NSControlStateValueOn;
}
- (void)edit:(NSButton *)button {
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"Пользовательский словарь слов";
    alert.informativeText=@"Введите слова через запятую или с новой строки. Эти слова не будут исправляться. После редактирования сохраните настройки.";
    NSScrollView *scroll=[[NSScrollView alloc] initWithFrame:NSMakeRect(0,0,390,180)];
    scroll.hasVerticalScroller=YES; scroll.borderType=NSBezelBorder;
    NSTextView *text=[[NSTextView alloc] initWithFrame:scroll.contentView.bounds];
    text.richText=NO; text.font=[NSFont systemFontOfSize:14]; text.string=self.words.stringValue;
    text.automaticSpellingCorrectionEnabled=NO; text.textContainerInset=NSMakeSize(6,6);
    scroll.documentView=text; alert.accessoryView=scroll;
    [alert addButtonWithTitle:@"Готово"]; [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:button.window completionHandler:^(NSModalResponse result){
        if(result==NSAlertFirstButtonReturn) self.words.stringValue=[[text.string componentsSeparatedByCharactersInSet:NSCharacterSet.newlineCharacterSet] componentsJoinedByString:@", "];
    }];
    [alert.window makeFirstResponder:text];
}
@end
static char optionsKey;
NSTextField *ss_options(NSButton *button,NSButton *autoBox,NSTextField *undo,NSButton *history,NSTextField *key,NSButton *images) {
    SSOptions *o=[SSOptions new]; o.words=[NSTextField new]; o.undoField=undo; o.autoBox=autoBox;
    o.historyBox=history; o.historyKey=key; o.images=images;
    objc_setAssociatedObject(button,@selector(edit:),o,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    button.target=o; button.action=@selector(edit:);
    for(NSButton *b in @[autoBox,history]) {b.target=o; b.action=@selector(sync:);}
    return o.words;
}
void ss_sync(NSButton *box) { [(SSOptions *)box.target sync:nil]; }

void ss_popup(NSMenu *source) {
    dispatch_async(dispatch_get_main_queue(), ^{
        NSMenu *menu=[NSMenu new]; menu.autoenablesItems=NO;
        id delegate=source.delegate;
        [delegate menuNeedsUpdate:source];
        NSArray *items=source.itemArray;
        [source removeAllItems];
        for(NSMenuItem *item in items) [menu addItem:item];
        [menu popUpMenuPositioningItem:nil atLocation:NSEvent.mouseLocation inView:nil];
    });
}

static NSURL *folder(void) {
    NSString *base=NSProcessInfo.processInfo.environment[@"XDG_CONFIG_HOME"];
    if(!base.length) base=[NSHomeDirectory() stringByAppendingPathComponent:@".config"];
    return [NSURL fileURLWithPath:[base stringByAppendingPathComponent:@"smartswitcher/images"] isDirectory:YES];
}
static NSArray<NSURL *> *files(void) {
    NSMutableArray *out=[NSMutableArray array];
    for(NSURL *url in [NSFileManager.defaultManager contentsOfDirectoryAtURL:folder() includingPropertiesForKeys:nil options:NSDirectoryEnumerationSkipsHiddenFiles error:nil]){
        NSNumber *regular=nil,*link=nil;
        [url getResourceValue:&regular forKey:NSURLIsRegularFileKey error:nil];
        [url getResourceValue:&link forKey:NSURLIsSymbolicLinkKey error:nil];
        if(regular.boolValue && !link.boolValue && [url.lastPathComponent hasPrefix:@"ss-"] && [url.pathExtension isEqual:@"png"]) [out addObject:url];
    }
    return [out sortedArrayUsingComparator:^NSComparisonResult(NSURL *a,NSURL *b){return [b.lastPathComponent compare:a.lastPathComponent];}];
}
static void trim(NSUInteger limit) {
    NSUInteger bytes=0,index=0;
    for(NSURL *u in files()){
        NSNumber *n=nil; [u getResourceValue:&n forKey:NSURLFileSizeKey error:nil];
        bytes+=n.unsignedIntegerValue;
        if(++index>limit || bytes>200*1024*1024) [NSFileManager.defaultManager removeItemAtURL:u error:nil];
    }
}
void ss_clear_images(void){ trim(0); }
void ss_capture_image(NSUInteger limit) {
    NSPasteboard *p=NSPasteboard.generalPasteboard;
    if([p.types containsObject:@"org.nspasteboard.ConcealedType"] || [p.types containsObject:@"org.nspasteboard.TransientType"]) return;
    NSData *png=[p dataForType:NSPasteboardTypePNG];
    if(!png) {
        NSData *tiff=[p dataForType:NSPasteboardTypeTIFF];
        if(!tiff || tiff.length>80000000) return;
        png=[[NSBitmapImageRep imageRepWithData:tiff] representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
    }
    if(!png.length || png.length>20000000) return;
    NSFileManager *fm=NSFileManager.defaultManager;
    if(![fm createDirectoryAtURL:folder() withIntermediateDirectories:YES attributes:@{NSFilePosixPermissions:@0700} error:nil])return;
    NSURL *first=files().firstObject;
    if(first && [png isEqualToData:[NSData dataWithContentsOfURL:first]])return;
    NSString *name=[NSString stringWithFormat:@"ss-%.6f-%@.png",NSDate.date.timeIntervalSince1970,NSUUID.UUID.UUIDString];
    if([fm createFileAtPath:[folder() URLByAppendingPathComponent:name].path contents:png attributes:@{NSFilePosixPermissions:@0600}]) trim(limit);
}
@interface SSImages:NSObject
@end
@implementation SSImages
+ (void)onDeleteClipboard:(NSMenuItem *)item {
    [NSFileManager.defaultManager removeItemAtURL:item.representedObject error:nil];
}
+ (void)pasteImage:(NSMenuItem *)item {
    NSData *png=[NSData dataWithContentsOfURL:item.representedObject];
    if(!png)return;
    NSPasteboard *p=NSPasteboard.generalPasteboard;
    [p clearContents];
    if([p setData:png forType:NSPasteboardTypePNG]) {
        [NSApp sendAction:NSSelectorFromString(@"onImageReady:") to:objc_getAssociatedObject(item,&optionsKey) from:item];
    }
}
@end
void ss_images_menu(NSMenu *menu,id controller) {
    NSMenu *images=[NSMenu new]; images.autoenablesItems=NO;
    for(NSURL *url in files()){
        CGImageSourceRef src=CGImageSourceCreateWithURL((__bridge CFURLRef)url,NULL);
        if(!src)continue;
        NSDictionary *props=CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(src,0,NULL));
        CGImageRef thumb=CGImageSourceCreateThumbnailAtIndex(src,0,(__bridge CFDictionaryRef)@{(id)kCGImageSourceCreateThumbnailFromImageAlways:@YES,(id)kCGImageSourceThumbnailMaxPixelSize:@88});
        CFRelease(src);
        if(!thumb)continue;
        NSString *title=[NSString stringWithFormat:@"  %@ × %@     %@",props[@"PixelWidth"],props[@"PixelHeight"],[NSDateFormatter localizedStringFromDate:[NSDate dateWithTimeIntervalSince1970:[[url.lastPathComponent substringFromIndex:3] doubleValue]] dateStyle:NSDateFormatterShortStyle timeStyle:NSDateFormatterShortStyle]];
        NSMenuItem *item=[[NSMenuItem alloc] initWithTitle:title action:@selector(pasteImage:) keyEquivalent:@""];
        item.target=SSImages.class; item.representedObject=url;
        CGFloat scale=44./MAX(CGImageGetWidth(thumb),CGImageGetHeight(thumb));
        item.image=[[NSImage alloc] initWithCGImage:thumb size:NSMakeSize(CGImageGetWidth(thumb)*scale,CGImageGetHeight(thumb)*scale)];
        CGImageRelease(thumb);
        [images addItem:item]; ss_clipboard_row(item);
        objc_setAssociatedObject(item,&optionsKey,controller,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    NSMenuItem *group=[[NSMenuItem alloc] initWithTitle:[NSString stringWithFormat:@"Изображения (%ld)",(long)images.numberOfItems] action:nil keyEquivalent:@""];
    if(images.numberOfItems)group.submenu=images; else group.enabled=NO;
    [menu addItem:group]; [menu addItem:NSMenuItem.separatorItem];
}
