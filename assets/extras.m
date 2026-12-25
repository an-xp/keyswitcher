#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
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
@interface SSImages:NSObject<NSMenuDelegate>
@property(nonatomic,weak) id controller;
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
- (void)menuNeedsUpdate:(NSMenu *)images {
    if(images.numberOfItems)return;
    id controller=self.controller;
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
    if(!images.numberOfItems) [images addItemWithTitle:@"Нет изображений" action:nil keyEquivalent:@""].enabled=NO;
}
@end
void ss_images_menu(NSMenu *menu,id controller) {
    NSMenu *images=[NSMenu new]; images.autoenablesItems=NO;
    SSImages *loader=[SSImages new];loader.controller=controller;
    objc_setAssociatedObject(images,&optionsKey,loader,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    images.delegate=loader;
    NSMenuItem *group=[[NSMenuItem alloc] initWithTitle:@"Изображения" action:nil keyEquivalent:@""];
    group.submenu=images;
    [menu addItem:group]; [menu addItem:NSMenuItem.separatorItem];
}

@interface SSAppSearch : NSSearchField
@property(nonatomic,weak) NSView *list;
@property(nonatomic,weak) NSTextField *empty;
@property(nonatomic,copy) NSArray<NSButton *> *rows;
@property(nonatomic,copy) NSArray<NSString *> *keys;
@end

@implementation SSAppSearch
- (void)filterApps:(id)sender {
    (void)sender;
    NSString *query=[self.stringValue stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    NSUInteger count=0;
    for(NSUInteger i=0;i<self.rows.count;i++){
        NSButton *row=self.rows[i];
        row.hidden=query.length && ![row.accessibilityLabel localizedCaseInsensitiveContainsString:query]
            && ![self.keys[i] localizedCaseInsensitiveContainsString:query];
        if(!row.hidden) count++;
    }
    CGFloat height=MAX(294,count*32);
    [self.list setFrameSize:NSMakeSize(466,height)];
    CGFloat top=height;
    for(NSButton *row in self.rows){
        if(row.hidden) continue;
        top-=32;
        [row setFrameOrigin:NSMakePoint(10,top+3)];
    }
    self.empty.hidden=count!=0;
    [self.list scrollPoint:NSMakePoint(0,height)];
}
@end

@interface SSAppPicker : NSObject
@property(nonatomic,strong) NSTextField *full, *filtered;
@property(nonatomic,strong) NSButton *mode, *manual;
@end

@implementation SSAppPicker
static NSMutableSet *appKeys(NSTextField *field) {
    NSMutableSet *keys=[NSMutableSet new];
    for(NSString *part in [field.stringValue componentsSeparatedByString:@","]) {
        NSString *key=[part stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
        if(key.length) [keys addObject:key];
    }
    return keys;
}
static NSDictionary *applicationNames(NSMutableDictionary<NSString *, NSURL *> *locations) {
    NSMutableDictionary *names=[NSMutableDictionary new];
    NSFileManager *fm=NSFileManager.defaultManager;
    for(NSString *root in @[@"/Applications",@"/System/Applications",[@"~/Applications" stringByExpandingTildeInPath]]) {
        NSDirectoryEnumerator *apps=[fm enumeratorAtURL:[NSURL fileURLWithPath:root isDirectory:YES]
            includingPropertiesForKeys:nil options:NSDirectoryEnumerationSkipsHiddenFiles|NSDirectoryEnumerationSkipsPackageDescendants errorHandler:nil];
        for(NSURL *url in apps) {
            if(apps.level>2){[apps skipDescendants];continue;}
            if(![url.pathExtension isEqual:@"app"])continue;
            NSString *key=[NSBundle bundleWithURL:url].bundleIdentifier;
            if(key.length) {
                names[key]=url.lastPathComponent.stringByDeletingPathExtension;
                locations[key]=url;
            }
        }
    }
    for(NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications)
        if(app.activationPolicy==NSApplicationActivationPolicyRegular && app.bundleIdentifier && app.localizedName) {
            names[app.bundleIdentifier]=app.localizedName;
            if(app.bundleURL) locations[app.bundleIdentifier]=app.bundleURL;
        }
    return names;
}
- (void)choose:(NSButton *)sender {
    NSAlert *alert=[NSAlert new];
    alert.messageText=@"Приложения и исключения";
    alert.informativeText=@"Определение логики работы программы в приложениях.";
    NSView *body=[[NSView alloc] initWithFrame:NSMakeRect(0,0,490,436)];
    NSPopUpButton *mode=[[NSPopUpButton alloc] initWithFrame:NSMakeRect(0,404,490,30) pullsDown:NO];
    [mode addItemsWithTitles:@[@"Работает во всех кроме выбранных",@"Работает только в выбранных"]];
    [mode selectItemAtIndex:self.mode.state];
    [body addSubview:mode];
    NSButton *manual=[NSButton checkboxWithTitle:@"Включить переключение раскладки сочетанием клавиш в выбранных приложениях" target:nil action:nil];
    manual.frame=NSMakeRect(4,346,480,48);
    manual.cell.wraps=YES;
    manual.state=self.manual.state;
    [body addSubview:manual];
    NSScrollView *scroll=[[NSScrollView alloc] initWithFrame:NSMakeRect(0,0,490,294)];
    scroll.hasVerticalScroller=YES; scroll.borderType=NSBezelBorder;
    [body addSubview:scroll];
    NSMutableSet *full=appKeys(self.full), *filtered=appKeys(self.filtered);
    NSMutableDictionary *locations=[NSMutableDictionary new];
    NSDictionary *names=applicationNames(locations);
    // Resolve a legacy display name to a single row, keeping ambiguous names intact.
    for(NSMutableSet *set in @[full,filtered]) {
        for(NSString *legacy in set.allObjects) {
            if(names[legacy]) continue;
            NSArray *matches=[names allKeysForObject:legacy];
            if(matches.count==1) {
                [set removeObject:legacy]; [set addObject:matches.firstObject];
            }
        }
    }
    NSMutableSet *keys=[NSMutableSet setWithArray:names.allKeys];
    [keys unionSet:full]; [keys unionSet:filtered];
    NSArray *ordered=[keys.allObjects sortedArrayUsingComparator:^NSComparisonResult(NSString *a,NSString *b){
        BOOL x=[full containsObject:a]||[filtered containsObject:a], y=[full containsObject:b]||[filtered containsObject:b];
        if(x!=y)return x?NSOrderedAscending:NSOrderedDescending;
        return [(names[a]?:a) localizedCaseInsensitiveCompare:(names[b]?:b)];
    }];
    CGFloat height=MAX(294,ordered.count*32);
    NSView *list=[[NSView alloc] initWithFrame:NSMakeRect(0,0,466,height)];
    NSMutableArray<NSButton *> *rows=[NSMutableArray new];
    for(NSString *key in ordered) {
        CGFloat y=height-32*(rows.count+1);
        NSButton *choice=[NSButton checkboxWithTitle:names[key]?:key target:nil action:nil];
        // Use the title for the icon so the native checkbox and hit area stay intact.
        NSURL *url=locations[key];
        NSImage *icon=url ? [NSWorkspace.sharedWorkspace iconForFile:url.path] : nil;
        if(!icon) icon=[NSImage imageNamed:NSImageNameApplicationIcon];
        if(icon) {
            NSTextAttachment *attachment=[NSTextAttachment new];
            attachment.image=icon;
            attachment.bounds=NSMakeRect(0,-5,20,20);
            NSMutableAttributedString *title=[[NSAttributedString attributedStringWithAttachment:attachment] mutableCopy];
            [title appendAttributedString:[[NSAttributedString alloc] initWithString:[@"  " stringByAppendingString:choice.title]
                attributes:@{NSFontAttributeName:choice.font,NSForegroundColorAttributeName:NSColor.labelColor}]];
            choice.accessibilityLabel=choice.title;
            choice.attributedTitle=title;
        }
        choice.frame=NSMakeRect(10,y+3,448,26);
        choice.state=[filtered containsObject:key];
        choice.enabled=![full containsObject:key];
        choice.toolTip=choice.enabled?key:@"Полное исключение в config.txt (exclude_apps)";
        [list addSubview:choice]; [rows addObject:choice];
    }
    scroll.documentView=list;
    [list scrollPoint:NSMakePoint(0,height)];
    NSTextField *empty=[NSTextField labelWithString:@"Приложения не найдены"];
    empty.frame=NSMakeRect(10,205,466,22);
    empty.alignment=NSTextAlignmentCenter;
    empty.textColor=NSColor.secondaryLabelColor;
    empty.hidden=rows.count!=0;
    [body addSubview:empty];
    SSAppSearch *search=[[SSAppSearch alloc] initWithFrame:NSMakeRect(2,304,486,28)];
    search.placeholderString=@"Поиск по названию или идентификатору";
    search.accessibilityLabel=@"Поиск приложений";
    search.list=list; search.rows=rows; search.keys=ordered; search.empty=empty;
    search.sendsSearchStringImmediately=YES;
    search.target=search; search.action=@selector(filterApps:);
    [body addSubview:search];
    alert.accessoryView=body;
    alert.window.initialFirstResponder=search;
    [alert addButtonWithTitle:@"Готово"]; [alert addButtonWithTitle:@"Отмена"];
    [alert beginSheetModalForWindow:sender.window completionHandler:^(NSModalResponse result){
        if(result!=NSAlertFirstButtonReturn)return;
        NSMutableArray *selected=[NSMutableArray new];
        for(NSUInteger i=0;i<rows.count;i++)
            if(rows[i].state==NSControlStateValueOn) [selected addObject:ordered[i]];
        self.mode.state=mode.indexOfSelectedItem;
        self.manual.state=manual.state;
        self.filtered.stringValue=[selected componentsJoinedByString:@","];
    }];
}
@end
void ss_apps(NSButton *button,NSTextField *full,NSTextField *filtered,NSButton *mode,NSButton *manual) {
    SSAppPicker *picker=[SSAppPicker new];
    picker.full=full;picker.filtered=filtered;picker.mode=mode;picker.manual=manual;
    objc_setAssociatedObject(button,@selector(choose:),picker,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    button.target=picker;button.action=@selector(choose:);
}

@interface SSAccess : NSObject
@end
@implementation SSAccess
+ (void)openAccess:(id)sender {
    NSWorkspace *workspace=NSWorkspace.sharedWorkspace;
    NSURL *url=[NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"];
    if(![workspace openURL:url]) {
        [workspace openURL:[NSURL URLWithString:@"x-apple.systempreferences:com.apple.preference.security"]];
    }
}
@end

void ss_access_button(NSButton *button) {
    button.target=SSAccess.class;
    button.action=@selector(openAccess:);
}
void ss_start_access(NSMenu *menu) {
    NSString *version=[NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"]?:@"";
    NSMenuItem *about=[menu addItemWithTitle:[@"Smartswitcher " stringByAppendingString:version] action:nil keyEquivalent:@""];
    about.enabled=NO;
    NSMenuItem *access=[menu addItemWithTitle:@"Универсальный доступ…" action:@selector(openAccess:) keyEquivalent:@""];
    access.target=SSAccess.class;
    void (^refresh)(void)=^{
        access.title=AXIsProcessTrusted()?@"Универсальный доступ включён…":@"Включить универсальный доступ…";
    };
    refresh();
    [NSTimer scheduledTimerWithTimeInterval:2 repeats:YES block:^(NSTimer *timer){(void)timer;refresh();}];
    dispatch_async(dispatch_get_main_queue(), ^{
        if(AXIsProcessTrusted()) return;
        NSAlert *alert=[NSAlert new];
        alert.messageText=@"Разрешите Smartswitcher исправлять текст";
        alert.informativeText=[NSString stringWithFormat:@"Для обработки клавиш и изменения текста в других приложениях нужен универсальный доступ. Включите Smartswitcher в системных настройках. Если программы нет в списке, нажмите «+» и выберите её.\n\nЗапущенная копия\n%@",NSBundle.mainBundle.bundlePath];
        [alert addButtonWithTitle:@"Открыть настройки"];
        [alert addButtonWithTitle:@"Позже"];
        [NSApp activateIgnoringOtherApps:YES];
        if([alert runModal]==NSAlertFirstButtonReturn) [SSAccess openAccess:nil];
    });
}
