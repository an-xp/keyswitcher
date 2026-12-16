/*
 * ax_bridge.c — минимальный мост к macOS Accessibility API.
 *
 * Возвращает заголовок фокусного окна процесса по его PID.
 * Компилируется build.rs только на macOS; вызывается из Rust
 * (см. src/macos/system.rs).
 *
 * Если пользователем НЕ выдано разрешение Accessibility,
 * AXUIElementSetMessagingTimeout гасит зависание, а функции
 * возвращают ошибку — мост честно отдаёт NULL.
 */

#include <ApplicationServices/ApplicationServices.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <stdint.h>
#include <math.h>

/* Таймаут обмена сообщениями с AX, сек. Защита от зависания на «глухих» приложениях. */
static const double kAXTimeout = 0.25;
/* Таймаут запроса границ каретки: вызывается из конвейера печати,
 * где каждая миллисекунда заметна, поэтому заметно короче основного. */
static const double kCaretAXTimeout = 0.1;

static char *cfstring_to_utf8_cstr(CFStringRef str) {
    if (str == NULL || CFGetTypeID(str) != CFStringGetTypeID()) {
        return NULL;
    }
    /* Быстрая дорожка */
    const char *ptr = CFStringGetCStringPtr(str, kCFStringEncodingUTF8);
    if (ptr != NULL) {
        return strdup(ptr);
    }
    /* Медленная дорожка */
    CFIndex length = CFStringGetLength(str);
    CFIndex maxSize = CFStringGetMaximumSizeForEncoding(length, kCFStringEncodingUTF8) + 1;
    if (maxSize <= 0) {
        return NULL;
    }
    char *buf = (char *)malloc((size_t)maxSize);
    if (buf == NULL) {
        return NULL;
    }
    if (!CFStringGetCString(str, buf, maxSize, kCFStringEncodingUTF8)) {
        free(buf);
        return NULL;
    }
    return buf;
}

/*
 * Заголовок фокусного окна процесса pid.
 * Возвращает malloc'ную UTF-8 строку (освободить через ax_bridge_free)
 * либо NULL, если получить недоступно (нет прав / нет окна / таймаут).
 */
char *ax_bridge_copy_title(pid_t pid) {
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    if (app == NULL) {
        return NULL;
    }
    AXUIElementSetMessagingTimeout(app, (Float32)kAXTimeout);

    AXValueRef winValue = NULL;
    AXError err = AXUIElementCopyAttributeValue(
        app, kAXFocusedWindowAttribute, (CFTypeRef *)&winValue);
    if (err != kAXErrorSuccess || winValue == NULL) {
        /* Откат на main window, если фокусного нет */
        err = AXUIElementCopyAttributeValue(
            app, kAXMainWindowAttribute, (CFTypeRef *)&winValue);
    }
    CFRelease(app);
    if (err != kAXErrorSuccess || winValue == NULL) {
        return NULL;
    }

    AXValueRef titleValue = NULL;
    err = AXUIElementCopyAttributeValue(
        (AXUIElementRef)winValue, kAXTitleAttribute, (CFTypeRef *)&titleValue);
    CFRelease(winValue);
    if (err != kAXErrorSuccess || titleValue == NULL) {
        return NULL;
    }

    char *result = cfstring_to_utf8_cstr((CFStringRef)titleValue);
    CFRelease(titleValue);
    return result;
}

void ax_bridge_free(const char *ptr) {
    free((void *)ptr);
}

/*
 * Выделенный текст фокусного элемента процесса pid (kAXSelectedTextAttribute).
 * Возвращает malloc'ную UTF-8 строку (освободить через ax_bridge_free)
 * либо NULL, если выделения нет / недоступно (нет прав, «глухое» приложение).
 */
char *ax_bridge_copy_selected_text(pid_t pid) {
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    if (app == NULL) {
        return NULL;
    }
    AXUIElementSetMessagingTimeout(app, (Float32)kAXTimeout);

    AXValueRef winValue = NULL;
    AXError err = AXUIElementCopyAttributeValue(
        app, kAXFocusedWindowAttribute, (CFTypeRef *)&winValue);
    CFRelease(app);
    if (err != kAXErrorSuccess || winValue == NULL) {
        return NULL;
    }

    /* Фокусный элемент внутри окна (текстовое поле с выделением). */
    AXUIElementRef element = NULL;
    err = AXUIElementCopyAttributeValue(
        (AXUIElementRef)winValue, kAXFocusedUIElementAttribute,
        (CFTypeRef *)&element);
    CFRelease(winValue);
    if (err != kAXErrorSuccess || element == NULL) {
        return NULL;
    }

    AXValueRef textValue = NULL;
    err = AXUIElementCopyAttributeValue(
        element, kAXSelectedTextAttribute, (CFTypeRef *)&textValue);
    CFRelease(element);
    if (err != kAXErrorSuccess || textValue == NULL) {
        return NULL;
    }

    char *result = NULL;
    if (CFGetTypeID(textValue) == CFStringGetTypeID()) {
        result = cfstring_to_utf8_cstr((CFStringRef)textValue);
    }
    CFRelease(textValue);
    return result;
}

/*
 * Экранные границы каретки (или выделения) фокусного текстового элемента
 * процесса pid: kAXSelectedTextRangeAttribute + kAXBoundsForRange.
 * Координаты — «экранные» AX/CG (origin — левый верхний угол главного
 * дисплея, y растёт вниз, единицы — поинты).
 * Возвращает 1 и заполняет x/y/w/h, либо 0 (нет прав, приложение не
 * поддерживает boundsForRange, таймаут).
 */
int ax_bridge_copy_caret_bounds(
    pid_t pid, long back,
    double *out_x, double *out_y, double *out_w, double *out_h) {
    if (out_x == NULL || out_y == NULL || out_w == NULL || out_h == NULL) {
        return 0;
    }
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    if (app == NULL) {
        return 0;
    }
    AXUIElementSetMessagingTimeout(app, (Float32)kCaretAXTimeout);

    /* Фокусный элемент сразу у приложения (фокусное окно не нужно). */
    AXUIElementRef element = NULL;
    AXError err = AXUIElementCopyAttributeValue(
        app, kAXFocusedUIElementAttribute, (CFTypeRef *)&element);
    CFRelease(app);
    if (err != kAXErrorSuccess || element == NULL) {
        return 0;
    }

    CFTypeRef selection = NULL, marker = NULL, pos = NULL, size = NULL;
    CFRange range = {0,0};
    CGRect rect = CGRectZero;
    int result = 0;
    AXUIElementCopyAttributeValue(element, kAXSelectedTextRangeAttribute, &selection);
    bool hasRange = selection && CFGetTypeID(selection) == AXValueGetTypeID() &&
        AXValueGetValue(selection, kAXValueCFRangeType, &range) &&
        range.location >= 0 && range.length >= 0;

    // Word, caret, preceding character, then Chromium/WebKit text markers.
    for (int pass = 0; pass < 4; ++pass) {
        CFTypeRef arg = NULL, bounds = NULL;
        CFStringRef attribute = kAXBoundsForRangeParameterizedAttribute;
        if (pass == 3) {
            AXUIElementCopyAttributeValue(element, CFSTR("AXSelectedTextMarkerRange"), &marker);
            if (!marker) break;
            arg = CFRetain(marker);
            attribute = CFSTR("AXBoundsForTextMarkerRange");
        } else {
            if (!hasRange) continue;
            CFRange r = range;
            if (pass == 0) {
                if (back <= 1 || range.length || range.location < back) continue;
                r = CFRangeMake(range.location-back, back-1);
            } else if (pass == 2) {
                if (range.location == 0 || range.length) continue;
                r = CFRangeMake(range.location-1, 1);
            }
            arg = AXValueCreate(kAXValueCFRangeType, &r);
        }
        if (!arg) continue;
        AXUIElementCopyParameterizedAttributeValue(element, attribute, arg, &bounds);
        CFRelease(arg);
        if (!bounds) continue;
        bool valid = CFGetTypeID(bounds)==AXValueGetTypeID() &&
            AXValueGetValue(bounds, kAXValueCGRectType, &rect);
        CFRelease(bounds);
        if (!valid || !isfinite(rect.origin.x) || !isfinite(rect.origin.y) ||
            !isfinite(rect.size.width) || rect.size.width < 0 ||
            !(rect.size.height > 0 && rect.size.height <= 120)) continue;
        if (pass == 0 && (rect.size.width == 0 || rect.size.width > back*rect.size.height*2)) continue;
        if (pass == 1 && !range.length && rect.size.width > rect.size.height) continue;
        if (pass == 2) rect.origin.x += rect.size.width;
        result = 1;
        break;
    }
    // A compact text field is a more useful fallback than the mouse pointer.
    if (!result) {
        AXUIElementCopyAttributeValue(element, kAXPositionAttribute, &pos);
        AXUIElementCopyAttributeValue(element, kAXSizeAttribute, &size);
        if (pos && size && CFGetTypeID(pos)==AXValueGetTypeID() &&
            CFGetTypeID(size)==AXValueGetTypeID() &&
            AXValueGetValue(pos,kAXValueCGPointType,&rect.origin) &&
            AXValueGetValue(size,kAXValueCGSizeType,&rect.size) &&
            isfinite(rect.origin.x) && isfinite(rect.origin.y) &&
            rect.size.width > 0 && rect.size.height > 0 && rect.size.height <= 320)
            result = 1;
    }
    if (selection) CFRelease(selection);
    if (marker) CFRelease(marker);
    if (pos) CFRelease(pos);
    if (size) CFRelease(size);
    CFRelease(element);
    if (!result) return 0;
    *out_x = rect.origin.x;
    *out_y = rect.origin.y;
    *out_w = rect.size.width;
    *out_h = rect.size.height;
    return 1;
}

/* Read at most 128 UTF-16 units before an empty selection. An empty
 * result means "do nothing"; NULL means the editor has no AX text API. */
char *ax_bridge_prefix(pid_t pid) {
    AXUIElementRef app = AXUIElementCreateApplication(pid);
    if (!app) return NULL;
    AXUIElementSetMessagingTimeout(app, (Float32)kAXTimeout);
    AXUIElementRef el = NULL;
    CFTypeRef range = NULL, value = NULL, role = NULL;
    AXValueRef request = NULL;
    CFRange caret;
    char *result = NULL;
    AXUIElementCopyAttributeValue(app, kAXFocusedUIElementAttribute, (CFTypeRef *)&el);
    if (!el) goto done;
    AXUIElementCopyAttributeValue(el, kAXSubroleAttribute, &role);
    if (role && CFEqual(role, kAXSecureTextFieldSubrole)) goto skip;
    AXUIElementCopyAttributeValue(el, kAXSelectedTextRangeAttribute, &range);
    if (!range || CFGetTypeID(range) != AXValueGetTypeID() ||
        !AXValueGetValue((AXValueRef)range, kAXValueCFRangeType, &caret)) goto done;
    if (caret.length || caret.location <= 0) goto skip;
    CFIndex len = caret.location > 128 ? 128 : caret.location;
    CFRange part = CFRangeMake(caret.location - len, len);
    request = AXValueCreate(kAXValueCFRangeType, &part);
    if (!request) goto skip;
    AXUIElementCopyParameterizedAttributeValue(el, kAXStringForRangeParameterizedAttribute, request, &value);
    if (!value) {
        AXUIElementCopyAttributeValue(el, kAXValueAttribute, &value);
        if (!value || CFGetTypeID(value) != CFStringGetTypeID()) goto done;
        if (CFStringGetLength(value) < caret.location) goto skip;
        CFStringRef slice = CFStringCreateWithSubstring(NULL, value, part);
        CFRelease(value);
        value = slice;
    }
    if (!value || CFGetTypeID(value) != CFStringGetTypeID() || CFStringGetLength(value) != len) goto skip;
    result = cfstring_to_utf8_cstr(value);
    if (result) goto done;
skip:
    result = strdup("");
done:
    if (value) CFRelease(value);
    if (request) CFRelease(request);
    if (range) CFRelease(range);
    if (role) CFRelease(role);
    if (el) CFRelease(el);
    CFRelease(app);
    return result;
}
