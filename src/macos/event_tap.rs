//! Конвейер режима печати: event tap, предиктор, ретро-фикс, хоткей
//! и спеллчек-подсказки (попап у каретки).
//!
//! [`TypingPipeline`] ставит на main run loop активный CGEventTap
//! (keyDown + flagsChanged), пропускает события через [`Predictor`] и при
//! уверенном определении языка переключает раскладку с исправлением уже
//! набранного префикса (backspace × k + посимвольный набор, [`Self::post_text`]).
//! Отдельно
//! обрабатываются два хоткея: конвертация (`convert_hotkey`, по умолчанию
//! тап Option) — при активном выделении конвертируется весь выделенный
//! текст (через AX или буфер обмена), иначе — последнее слово; и варианты
//! замены (`suggest_hotkey`, по умолчанию тап Ctrl) — попап с вариантами
//! для выделенного слова. Оба работают и при выключенном `typing_detect`.
//! По завершении слова разделителем (пробел) неизвестное слово проверяется
//! спеллчеком ([`crate::spell`]) и при наличии вариантов показывается попап
//! [`SuggestPanel`]: цифры 1–9 применяют вариант, Esc закрывает.
//!
//! Свойства:
//! * свои пост-события пропускаются по `kCGEventSourceStateID != HID(1)`;
//! * события с модификаторами (кроме Shift) не анализируются и не меняются;
//! * Secure Input / отключение тапа системой → молчаливая деградация
//!   (ре-включение тапа, ничего не переключаем);
//! * первый запуск без разрешения Accessibility: конвейер живёт без тапа,
//!   `tick` периодически пытается его создать — после выдачи разрешения
//!   в «Универсальном доступе» режим печати включается без перезапуска;
//! * приложения из `exclude_apps` и собственное окно настроек не трогаем.

use std::time::{Duration, Instant};

use crate::config::{Config, Hotkey, HotkeyMods};
use crate::engine::{Layout, System};
use crate::keymap::{codes, KeyChars};
use crate::layout_convert::LayoutConverter;
use crate::macos::ffi;
use crate::macos::keymap::RuntimeKeymap;
use crate::macos::pasteboard;
use crate::macos::sound;
use crate::macos::suggest_panel::SuggestPanel;
use crate::macos::system::{ax_caret_bounds, ax_selected_text, MacSystem};
use crate::predictor::{CommittedWord, Decision, Predictor, PredictorConfig};
use crate::spell::{self, SpellConfig, SuggestionKind};

/// Маска событий тапа: keyDown + flagsChanged.
const LEFT_MOUSE_DOWN: u32 = 1;
const TAP_MASK: ffi::CGEventMask = (1 << LEFT_MOUSE_DOWN)
    | (1 << ffi::KCG_EVENT_KEY_DOWN as u64)
    | (1 << ffi::KCG_EVENT_FLAGS_CHANGED as u64);
/// Лимит UTF-16-единиц на одно unicode-событие (поле события ограничено ~20).
const UNICODE_CHUNK: usize = 20;
/// Время жизни попапа подсказок без взаимодействия.
const SUGGEST_TIMEOUT: Duration = Duration::from_secs(8);
/// Задержка конвертации выделения после нажатия хоткея: колбэк тапа
/// возвращается сразу, а AX-обмен идёт уже вне тапа (на main run loop).
const CONVERT_DELAY: f64 = 0.05;
/// Верхняя граница размера выделения для конвертации: замена длинного текста
/// посимвольным вводом становится заметно медленной.
const MAX_SELECTION_CHARS: usize = 10_000;
/// Ожидание копирования (Cmd+C → смена буфера): не изменился — выделения нет.
const CLIP_COPY_TIMEOUT: Duration = Duration::from_millis(400);
/// Интервал опроса буфера обмена в фазе копирования/восстановления.
const CLIP_POLL_INTERVAL: f64 = 0.03;
/// Задержка перед восстановлением буфера после Cmd+V (приложение читает
/// буфер асинхронно — ранняя замена вставила бы старый текст).
const CLIP_RESTORE_DELAY: Duration = Duration::from_millis(350);
/// Режим буферного конвейера конверации/подсказок для выделения.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipPhase {
    /// Скопировали (Cmd+C), ждём изменения буфера.
    Copy,
    /// Действие выполнено (вставка для Convert; попап для Suggest),
    /// ждём перед восстановлением буфера.
    Paste,
}

/// Зачем запущен буферный конвейер.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipPurpose {
    /// Конвертация выделения: скопировать → заменить → Cmd+V.
    Convert,
    /// Варианты замены: скопировать → показать попап (без вставки).
    Suggest,
}

/// Состояние асинхронной работы с выделением через буфер обмена.
struct ClipConvert {
    phase: ClipPhase,
    /// Цель конвейера (конвертация или варианты замены).
    purpose: ClipPurpose,
    /// Буфер до копирования: строка — восстановим после вставки,
    /// `None` — не-строковое содержимое (не умеем сохранять).
    old_string: Option<String>,
    /// Счётчик изменений до нашего Cmd+C.
    old_count: isize,
    /// Счётчик после нашей записи конверта (защита восстановления).
    our_count: isize,
    /// Дедлайн текущей фазы (ожидание копирования / восстановление).
    deadline: Instant,
}

/// «Рецепт» применения варианта исправления.
#[derive(Debug, Clone)]
struct SuggestFix {
    /// Сколько backspace нажать: слово + разделитель (автопопап) либо 1 —
    /// при активном выделении backspace удаляет выделение целиком.
    backspaces: usize,
    /// Что ввести (исправление + разделитель либо просто вариант).
    text: String,
    /// Целевая раскладка для варианта-конвертации (`None` — не переключать).
    layout: Option<Layout>,
}

/// Какой хоткей запустил отложенную работу (конвертация или варианты).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TapKind {
    Convert,
    Suggest,
}

/// Режим печати: тап + предиктор + постинг событий + попап подсказок.
pub struct TypingPipeline {
    predictor: Predictor,
    keymap: RuntimeKeymap,
    /// Конвертер текста EN↔RU (для выделенного текста).
    converter: LayoutConverter,
    previous_conversion: Option<(String, String, Layout)>,
    system: MacSystem,
    /// Проекция конфигурации, обновляется из tick().
    typing_detect: bool,
    retro_fix: bool,
    hotkey: Hotkey,
    /// Хоткей вариантов замены выделенного слова (по умолчанию тап Ctrl).
    suggest_hotkey: Hotkey,
    /// Настройки спеллчека (проекция конфигурации).
    spell: SpellConfig,
    /// Короткий звук при автопереключении раскладки.
    sound_switch: bool,
    /// Короткий звук при показе попапа подсказок.
    sound_suggest: bool,
    /// Попап подсказок (создаётся вместе с конвейером, скрыт).
    suggest_panel: SuggestPanel,
    /// «Рецепты» исправлений для показанного попапа.
    pending_fixes: Vec<SuggestFix>,
    /// Зеркало видимости попапа (тап и AppKit живут на main run loop).
    panel_visible: bool,
    /// Когда показан попап (таймаут).
    panel_shown_at: Option<Instant>,
    /// Приложение, для которого показан попап (скрытие при смене).
    panel_app: Option<(String, String)>,
    /// Кэш активного приложения из tick() — AX-вызовы в колбэке тапа
    /// запрещены (синхронный обмен с таймаутом 0.25 c тормозит печать).
    current_app: Option<(String, String)>,
    autocorrect: bool,
    pub(crate) show_history: bool,
    extras: Config,
    last_space: bool,
    can_filter: bool,
    undo: Option<(i64, String, String)>,
    undo_pending: bool,
    scripts: super::mixed::WordScripts,
    mixed_check: Option<i64>,
    mixed_guard: Option<(i64, String)>,
    mixed_apply: Option<(i64, String, String)>,
    pending_word: Option<(CommittedWord, Layout, i64)>,
    /// CGEventSource для наших пост-событий (CombinedSessionState).
    posting_source: ffi::CGEventSourceRef,
    /// Порт тапа (для ре-включения после DisabledByTimeout).
    tap_port: ffi::CFMachPortRef,
    /// Run-loop source тапа (чтобы снять при остановке).
    tap_source: ffi::CFRunLoopSourceRef,
    /// Текущие флаги-модификаторы (из flagsChanged).
    flags: ffi::CGEventFlags,
    /// Активное окно в исключениях или это мы сами → не вмешиваемся.
    excluded: bool,
    filtered: bool,
    only_listed: bool,
    code: super::code_context::CodeContext,
    /// Последняя раскладка, которую мы видели/применяли (детект ручной смены).
    last_layout: Option<Layout>,
    /// Имя нашего бинарника (детект собственного окна настроек).
    own_exe: Option<String>,
    /// Взведённый тап модификатора (модификаторы нажаты без других клавиш)
    /// и какой это хоткей; `None` — не взведён.
    mod_tap_armed: Option<TapKind>,
    /// Какая работа запланирована one-shot таймером (после тапа хоткея).
    pending_tap: TapKind,
    /// Таймер конвертации: one-shot (отложенный старт после хоткея) либо
    /// повторяющийся (опрос буфера обмена); `null` — не запланирован.
    convert_timer: ffi::CFRunLoopTimerRef,
    /// Активная конвертация выделения через буфер обмена (`None` — нет).
    clip: Option<ClipConvert>,
}

impl TypingPipeline {
    /// Создаёт конвейер и вешает тап на main run loop. Всегда возвращает
    /// конвейер: если тап создать не удалось (обычно первый запуск без
    /// разрешения Accessibility), он работает в деградировавшем режиме,
    /// а [`Self::tick`] повторяет попытку, пока разрешение не выдадут.
    pub fn install(config: &Config) -> Option<Box<Self>> {
        let posting_source =
            unsafe { ffi::CGEventSourceCreate(ffi::KCG_EVENT_SOURCE_STATE_COMBINED) };
        if posting_source.is_null() {
            log::warn!("Режим печати: не удалось создать CGEventSource");
            return None;
        }

        // Конвейер сначала (колбэку нужен указатель на него как userInfo),
        // поля тапа заполняем по мере создания ресурсов; тап не сработает
        // раньше, чем его source добавлен в run loop. Владение ресурсами —
        // у структуры: в путях ошибки Drop освобождает только созданное
        // (null-поля пропускаются), ручных CFRelease здесь нет.
        let keymap = RuntimeKeymap::build();
        let converter = LayoutConverter::new(&keymap);
        let mut pipeline = Box::new(Self {
            predictor: Predictor::new(
                crate::predictor::LangPair::load_embedded(),
                predictor_cfg(config),
            ),
            keymap,
            converter,
            previous_conversion: None,
            system: MacSystem::new(),
            typing_detect: config.typing_detect,
            retro_fix: config.retro_fix,
            hotkey: config.convert_hotkey,
            suggest_hotkey: config.suggest_hotkey,
            spell: spell_cfg(config),
            sound_switch: config.sound_switch,
            sound_suggest: config.sound_suggest,
            suggest_panel: SuggestPanel::new(),
            pending_fixes: Vec::new(),
            panel_visible: false,
            panel_shown_at: None,
            panel_app: None,
            current_app: None,
            autocorrect: config.spell_autocorrect,
            show_history: false,
            extras: config.clone(),
            last_space: false,
            can_filter: false,
            undo: None,
            undo_pending: false,
            scripts: Default::default(),
            mixed_check: None,
            mixed_guard: None,
            mixed_apply: None,
            pending_word: None,
            posting_source,
            tap_port: core::ptr::null_mut(),
            tap_source: core::ptr::null_mut(),
            flags: 0,
            excluded: false,
            filtered: false,
            only_listed: config.only_listed,
            code: Default::default(),
            last_layout: None,
            own_exe: std::env::current_exe()
                .ok()
                .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())),
            mod_tap_armed: None,
            pending_tap: TapKind::Convert,
            convert_timer: core::ptr::null_mut(),
            clip: None,
        });
        // Клик по кнопке попапа должен попасть в конвейер: адрес аллокации
        // Box стабилен, пока конвейер жив.
        let pipe_ptr: *mut TypingPipeline = pipeline.as_mut();
        pipeline.suggest_panel.set_pipe(pipe_ptr);

        // Тап: активный (может менять/поглощать события). При первом
        // запуске без разрешения Accessibility создание не удастся —
        // тогда конвейер остаётся без тапа, а tick() будет повторять
        // попытку, пока разрешение не выдадут (без перезапуска).
        if !pipeline.try_install_tap() {
            log::warn!("Режим печати: тап не создан — жду разрешение Accessibility");
        }
        Some(pipeline)
    }

    /// Пытается создать event tap и добавить его source в main run loop.
    /// Вызывается из [`Self::install`] и повторно из [`Self::tick`], пока
    /// тап не появится: `CGEventTapCreate` возвращает NULL без разрешения
    /// Accessibility, а после его выдачи в System Settings тап начинает
    /// работать у уже запущенного процесса — достаточно создать его заново.
    /// `false` — тапа по-прежнему нет (весь режим печати, включая хоткей,
    /// остаётся выключенным до следующей попытки).
    fn try_install_tap(&mut self) -> bool {
        if !self.tap_port.is_null() {
            return true;
        }
        let user_info: *mut TypingPipeline = self;

        // A passive tap cannot replace text and would prevent a retry after consent.
        if !unsafe { ffi::AXIsProcessTrusted() } {
            return false;
        }
        let tap_port = unsafe {
            ffi::CGEventTapCreate(
                ffi::KCG_SESSION_EVENT_TAP,
                ffi::KCG_HEAD_INSERT_EVENT_TAP,
                ffi::KCG_EVENT_TAP_OPTION_DEFAULT,
                TAP_MASK,
                tap_callback,
                user_info.cast(),
            )
        };
        if tap_port.is_null() {
            return false;
        }
        let tap_source =
            unsafe { ffi::CFMachPortCreateRunLoopSource(core::ptr::null_mut(), tap_port, 0) };
        if tap_source.is_null() {
            unsafe {
                ffi::CFRelease(tap_port as ffi::CFTypeRef);
            }
            log::warn!("Режим печати: run-loop source не создан");
            return false;
        }
        self.tap_port = tap_port;
        self.can_filter = true;
        self.tap_source = tap_source;
        unsafe {
            ffi::CFRunLoopAddSource(
                ffi::CFRunLoopGetMain(),
                tap_source,
                ffi::kCFRunLoopCommonModes,
            );
        }
        log::info!("Режим печати: активный тап установлен");
        true
    }

    /// Периодический тик из поллинга (UI NSTimer / headless CFRunLoopTimer):
    /// обновляет конфиг, исключения, дотягивает тап после выдачи разрешения
    /// Accessibility и следит за попапом подсказок (смена приложения, таймаут).
    pub fn tick(&mut self, system: &mut MacSystem, config: &Config) {
        // Тап мог не создаться на старте (первый запуск без разрешения
        // Accessibility) — пробуем, пока пользователь его не выдаст.
        if self.tap_port.is_null() {
            self.try_install_tap();
        }
        self.typing_detect = config.typing_detect;
        self.retro_fix = config.retro_fix;
        if self.hotkey != config.convert_hotkey || self.suggest_hotkey != config.suggest_hotkey {
            self.mod_tap_armed = None;
        }
        self.hotkey = config.convert_hotkey;
        self.suggest_hotkey = config.suggest_hotkey;
        self.spell = spell_cfg(config);
        self.autocorrect = config.spell_autocorrect;
        if !self.autocorrect {
            self.undo = None;
        }
        if self.extras.words != config.words || self.predictor.personal.len() != config.words.len()
        {
            self.predictor.personal = config.words.iter().map(|w| w.to_lowercase()).collect();
        }
        if self.extras.words != config.words
            || self.extras.allow_manual != config.allow_manual
            || self.extras.detect_code != config.detect_code
            || self.extras.typing_detect != config.typing_detect
            || self.extras.min_prefix_chars != config.min_prefix_chars
            || self.extras.switch_threshold != config.switch_threshold
            || self.extras.history_key != config.history_key
            || self.extras.undo_key != config.undo_key
            || self.extras.single_space != config.single_space
            || self.extras.fix_caps != config.fix_caps
            || self.extras.clipboard_history != config.clipboard_history
        {
            self.extras.clone_from(config);
        }
        self.sound_switch = config.sound_switch;
        self.sound_suggest = config.sound_suggest;
        // Хоткей работает независимо от typing_detect, поэтому слова
        // отслеживаются всегда; автопереключение (включая карту коротких
        // слов) выключено флагом enabled.
        self.predictor.update_config(predictor_cfg(config));

        // Исключения: приложение из exclude_apps или мы сами (окно настроек).
        let mut active: Option<(String, String)> = None;
        self.only_listed = config.only_listed;
        let old_policy = (self.excluded, self.filtered);
        self.filtered = false;
        self.excluded = false;
        if let Some(win) = system.active_window() {
            self.excluded = is_own_app(&win.app_id, &win.app_name, self.own_exe.as_deref())
                || config.is_excluded(&win.app_id)
                || config.is_excluded(&win.app_name);
            self.filtered = config.typing_filtered(&win.app_id, &win.app_name);
            active = Some((win.app_id, win.app_name));
        }
        if self.current_app != active || old_policy != (self.excluded, self.filtered) {
            self.code.reset();
            self.scripts = Default::default();
            self.hide_suggest_panel();
            self.mod_tap_armed = None;
            self.undo = None;
            self.last_space = false;
            self.previous_conversion = None;
            self.cancel_pending_input();
            self.predictor.forget_last();
        }
        self.current_app = active.clone();

        // Попап подсказок: закрываем при исключении, таймауте и смене
        // приложения (исправление «в чужое окно» бессмысленно).
        if self.panel_visible {
            let app_changed = match (&self.panel_app, &active) {
                (Some((id, name)), Some((cur_id, cur_name))) => cur_id != id && cur_name != name,
                (None, Some(_)) => false, // приложение ещё не зафиксировано
                _ => true,
            };
            let timed_out = self
                .panel_shown_at
                .is_some_and(|t| t.elapsed() > SUGGEST_TIMEOUT);
            if self.excluded || timed_out || app_changed {
                self.hide_suggest_panel();
            }
        }

        // Watchdog: тап мог быть выключен системой (Secure Input, таймаут).
        // Восстановление делаем здесь, а не только в колбэке.
        if !self.tap_port.is_null() {
            unsafe {
                ffi::CGEventTapEnable(self.tap_port, true);
            }
        }
    }

    /// Назначенное сочетание не должно одновременно запускать команду редактора.
    fn on_key_down(&mut self, event: ffi::CGEventRef) -> ffi::CGEventRef {
        // 1. Только «аппаратные» события: наши посты имеют другой sourceStateID.
        let state_id =
            unsafe { ffi::CGEventGetIntegerValueField(event, ffi::KCG_EVENT_SOURCE_STATE_ID) };
        if state_id != i64::from(ffi::KCG_EVENT_SOURCE_STATE_HID) {
            return event;
        }
        // Любая клавиша отменяет одиночное нажатие модификатора.
        self.mod_tap_armed = None;
        self.flags = unsafe { ffi::CGEventGetFlags(event) };
        let keycode =
            unsafe { ffi::CGEventGetIntegerValueField(event, ffi::KCG_KEYBOARD_EVENT_KEYCODE) };
        let Ok(keycode) = u8::try_from(keycode) else {
            return event;
        };

        let space = !self.excluded
            && !self.filtered
            && !self.code.active()
            && self.can_filter
            && keycode == codes::SPACE
            && mods_match(HotkeyMods::default(), self.flags);
        if self.extras.single_space && self.last_space && space {
            return core::ptr::null_mut();
        }
        self.last_space = space;
        self.cancel_pending_input();
        let hit = |h: Hotkey| h.key == Some(keycode) && mods_match(h.mods, self.flags);
        let active = !self.excluded && self.can_filter;
        if active && self.autocorrect && self.undo.is_some() && hit(self.extras.undo_key) {
            self.hide_suggest_panel();
            if self.clip.is_none() && self.arm_convert_timer(CONVERT_DELAY, 0.) {
                self.undo_pending = true;
            }
            return core::ptr::null_mut();
        }
        self.undo = None;
        if active && self.extras.clipboard_history && hit(self.extras.history_key) {
            self.predictor.forget_last();
            self.hide_suggest_panel();
            self.show_history = true;
            return core::ptr::null_mut();
        }
        let convert = self.manual_allowed() && self.hotkey_matches(keycode);
        if !convert && keycode == codes::SPACE && mods_match(HotkeyMods::default(), self.flags) {
            if let Some((original, inserted, _)) = &mut self.previous_conversion {
                original.push(' ');
                inserted.push(' ');
            }
        } else if !convert {
            self.previous_conversion = None;
        }
        if unsafe { ffi::CGEventGetIntegerValueField(event, ffi::KCG_KEYBOARD_EVENT_AUTOREPEAT) }
            == 1
        {
            return if convert {
                core::ptr::null_mut()
            } else {
                event
            };
        }

        // 3. Открытый попап подсказок: цифра 1–9 применяет вариант, Esc
        // закрывает; обе поглощаются. Любая другая клавиша закрывает
        // попап и пропускается дальше (печать не прерывается).
        if self.panel_visible {
            if keycode == codes::ESCAPE {
                self.hide_suggest_panel();
                return core::ptr::null_mut();
            }
            let disallowed = ffi::KCG_FLAG_CONTROL
                | ffi::KCG_FLAG_OPTION
                | ffi::KCG_FLAG_COMMAND
                | ffi::KCG_FLAG_NUMERIC_PAD
                | ffi::KCG_FLAG_SHIFT;
            if self.flags & disallowed == 0 {
                if let Some(index) = digit_index(keycode).filter(|&i| i < self.pending_fixes.len())
                {
                    self.apply_suggest_fix(index);
                    return core::ptr::null_mut();
                }
            }
            self.hide_suggest_panel();
            // Событие не поглощаем — обычная печать продолжается.
        }

        // 4. Хоткеи работают всегда (модификаторы сверяем точно).
        if convert {
            log::debug!("хоткей: нажатие распознано (keycode={keycode:#x})");
            self.request_convert();
            return core::ptr::null_mut();
        }
        if self.manual_allowed() && self.suggest_hotkey_matches(keycode) {
            log::debug!("хоткей вариантов: нажатие распознано (keycode={keycode:#x})");
            self.request_suggest();
            return event;
        }

        // 5. В исключениях не вмешиваемся — и слова не запоминаем
        // (иначе хоткей мог бы конвертировать слово, набранное в
        // исключённом приложении, уже из чужого окна).
        // При typing_detect=false слова всё же трекаются — для хоткея;
        // сами решения подавлены enabled=false (см. tick).
        if self.excluded {
            self.predictor.forget_last();
            self.hide_suggest_panel();
            return event;
        }

        // 6. Модификаторы кроме Shift (и Caps) — не печатаем: сброс слова.
        let disallowed = ffi::KCG_FLAG_CONTROL
            | ffi::KCG_FLAG_OPTION
            | ffi::KCG_FLAG_COMMAND
            | ffi::KCG_FLAG_NUMERIC_PAD;
        if self.flags & disallowed != 0 {
            if keycode != codes::SPACE {
                self.scripts = Default::default();
                self.code.reset();
            }
            self.predictor.forget_last();
            return event;
        }

        // 7. Определяем текущую раскладку и ручную смену.
        let current_layout = self.current_layout();
        let manual_change = match (self.last_layout, current_layout) {
            (Some(prev), cur) => prev != cur,
            (None, _) => false,
        };
        self.last_layout = Some(current_layout);
        if current_layout == Layout::Other {
            self.scripts = Default::default();
            self.predictor.reset_word();
            return event;
        }

        // 8. Печатаем в предиктор (Shift XOR Caps — фактический регистр).
        let shift = self.flags & ffi::KCG_FLAG_SHIFT != 0;
        let caps = self.flags & ffi::KCG_FLAG_ALPHA_SHIFT != 0;
        let in_code = if self.extras.detect_code
            && !self.filtered
            && (current_layout == Layout::En || self.code.active())
        {
            self.code.feed(
                keycode,
                if current_layout == Layout::En {
                    self.keymap
                        .chars_for(keycode, shift)
                        .and_then(|pair| pair.0)
                } else {
                    Some(' ')
                },
                Instant::now(),
            )
        } else {
            self.code.reset();
            false
        };
        let letter = self
            .keymap
            .chars_for(keycode, shift)
            .and_then(|(en, ru)| if current_layout == Layout::En { en } else { ru })
            .is_some_and(char::is_alphabetic);
        if letter {
            self.scripts.letter(current_layout, self.code.active());
        }
        let mixed = self.scripts.mixed();
        let protected = in_code || self.filtered || self.scripts.code();
        let automatic = !protected && !mixed;
        if !letter && keycode != codes::BACKSPACE {
            self.scripts = Default::default();
        }
        let mut cfg = predictor_cfg(&self.extras);
        cfg.enabled &= automatic;
        self.predictor.update_config(cfg);
        let decision = self.predictor.feed_key(
            keycode,
            shift ^ caps,
            current_layout,
            manual_change,
            &self.keymap,
            Instant::now(),
        );

        // 9. Решение: переключение + ретро-фикс; иначе — спеллчек
        // зафиксированного слова (попап у каретки).
        let target = match &decision {
            Decision::SwitchAndFix { layout, .. } => *layout,
            Decision::None => current_layout,
        };
        if self.retro_fix {
            if let Some(pair) = self.predictor.switched_pair(target) {
                self.previous_conversion = Some(pair);
            }
        }
        let committed = self.predictor.take_committed();
        // Never treat the tail of a mixed word as a separate typo or short word.
        if keycode == codes::SPACE
            && (mixed || committed.as_ref().is_some_and(|w| w.auto_switched))
            && matches!(decision, Decision::None)
        {
            if !protected && self.spell.enabled && self.clip.is_none() {
                if let Some(pid) = self.system.frontmost_pid() {
                    if self.arm_convert_timer(0.035, 0.) {
                        self.mixed_check = Some(pid);
                    }
                }
            }
            return event;
        }
        if let Decision::SwitchAndFix {
            layout,
            replacement,
            typed,
        } = decision
        {
            self.apply_switch(current_layout, layout, &replacement, typed);
        } else if let Some(word) = committed {
            if automatic
                && (self.spell.enabled || self.autocorrect || self.extras.fix_caps)
                && word.sep == Some(' ')
                && !word.auto_switched
                && self.clip.is_none()
            {
                if let Some(pid) = self.system.frontmost_pid() {
                    if self.arm_convert_timer(0.035, 0.0) {
                        self.pending_word = Some((word, current_layout, pid));
                    }
                }
            }
        }
        event
    }

    fn caret_anchor(&mut self, back: usize) -> Option<(f64, f64, f64)> {
        let pid = self.system.frontmost_pid()?;
        let (x, y, _, h) = ax_caret_bounds(pid, back)?;
        Some((x, y, h))
    }

    fn maybe_suggest(&mut self, word: &CommittedWord, current: Layout, pid: i64) {
        self.pending_fixes.clear();
        let (typed_view, other_view) = match current {
            Layout::En => (word.view_en.as_deref(), word.view_ru.as_deref()),
            Layout::Ru => (word.view_ru.as_deref(), word.view_en.as_deref()),
            Layout::Other => return,
        };
        let Some(typed_view) = typed_view else {
            return;
        };
        if crate::predictor::is_acronym(typed_view)
            || self.predictor.personal.contains(&typed_view.to_lowercase())
        {
            return;
        }
        if self.extras.fix_caps {
            if let Some(fixed) = caps_fix(typed_view) {
                let expected = format!("{typed_view} ");
                if crate::macos::system::ax_prefix(pid)
                    .is_some_and(|p| verified_suffix(&p, &expected))
                    && self.system.frontmost_pid() == Some(pid)
                {
                    unsafe {
                        self.post_backspaces(expected.chars().count());
                        self.post_unicode(&format!("{fixed} "));
                    }
                    self.predictor.forget_last();
                    return;
                }
            }
        }
        if !self.autocorrect && !self.spell.enabled {
            return;
        }
        let mut suggestions = spelling_candidates(
            self.predictor.langs(),
            typed_view,
            other_view,
            &self.spell,
            self.autocorrect,
        );
        if suggestions.is_empty() {
            return;
        }

        let expected = format!("{typed_view} ");
        let auto = self.autocorrect
            && word.typed == typed_view.chars().count()
            && unique_typo(&suggestions)
            && crate::macos::system::ax_prefix(pid).is_some_and(|p| verified_suffix(&p, &expected))
            && self.system.frontmost_pid() == Some(pid)
            && self.current_layout() == current;
        if !auto && !self.spell.enabled {
            return;
        }
        suggestions.truncate(self.spell.max_suggestions);
        // «Рецепты»: стереть слово+пробел, ввести вариант+пробел.
        // Конвертации раскладки — с переключением (как хоткей конвертации).
        let sep = word.sep.unwrap_or(' ');
        self.pending_fixes = suggestions
            .iter()
            .map(|s| SuggestFix {
                backspaces: word.typed + 1,
                text: format!("{}{}", s.text, sep),
                layout: (s.kind == SuggestionKind::Layout).then_some(match current {
                    Layout::En => Layout::Ru,
                    _ => Layout::En,
                }),
            })
            .collect();
        if auto {
            self.undo = Some((pid, expected, self.pending_fixes[0].text.clone()));
            self.apply_suggest_fix(0);
            return;
        }
        let labels: Vec<String> = suggestions
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}  {}", i + 1, s.text))
            .collect();

        self.present_choices(&labels, &expected);
    }

    fn check_mixed(&mut self, pid: i64) {
        if self.excluded
            || self.filtered
            || !self.spell.enabled
            || self.system.frontmost_pid() != Some(pid)
        {
            return;
        }
        let Some(prefix) = crate::macos::system::ax_prefix(pid) else {
            return;
        };
        let Some(word) = prefix
            .strip_suffix(' ')
            .and_then(|s| s.split_whitespace().next_back())
        else {
            return;
        };
        let expected = format!("{word} ");
        if !verified_suffix(&prefix, &expected) {
            return;
        }
        let candidates = super::mixed::choices(
            word,
            &self.converter,
            self.predictor.langs(),
            &self.predictor.personal,
            &self.spell,
        );
        if candidates.is_empty() {
            return;
        }
        self.mixed_guard = Some((pid, expected.clone()));
        let labels: Vec<_> = candidates
            .iter()
            .enumerate()
            .map(|(i, w)| format!("{}  {}", i + 1, w))
            .collect();
        self.pending_fixes = candidates
            .into_iter()
            .map(|w| SuggestFix {
                backspaces: expected.chars().count(),
                text: format!("{w} "),
                layout: None,
            })
            .collect();
        self.present_choices(&labels, &expected);
    }

    fn present_choices(&mut self, labels: &[String], expected: &str) {
        let anchor = self.caret_anchor(expected.encode_utf16().count());
        if !self.suggest_panel.show(labels, anchor) {
            self.hide_suggest_panel();
            return;
        }
        self.panel_visible = true;
        self.panel_shown_at = Some(Instant::now());
        self.panel_app = self.current_app.clone();
        if self.sound_suggest {
            sound::play_suggest();
        }
        log::info!(
            "Режим печати: попап подсказок (вариантов: {})",
            labels.len()
        );
    }

    /// Прячет попап подсказок и забывает «рецепты».
    fn hide_suggest_panel(&mut self) {
        if self.panel_visible {
            self.suggest_panel.hide();
            self.panel_visible = false;
        }
        self.pending_fixes.clear();
        self.mixed_guard = None;
        self.panel_shown_at = None;
        self.panel_app = None;
    }

    /// Применяет вариант исправления из попапа (клик мышью или цифра).
    pub(crate) fn apply_suggest_fix(&mut self, index: usize) {
        let Some(fix) = self.pending_fixes.get(index).cloned() else {
            return;
        };
        let guard = self.mixed_guard.take();
        self.hide_suggest_panel();
        if let Some((pid, expected)) = guard {
            if self.clip.is_none()
                && self.convert_timer.is_null()
                && self.arm_convert_timer(0.01, 0.)
            {
                self.mixed_apply = Some((pid, expected, fix.text));
            }
            return;
        }
        // Раскладка переключается ДО набора: keycode-события переводятся
        // приложением по текущей раскладке (см. `post_text`). Не удалось —
        // весь ввод уходит unicode-событиями (не зависят от раскладки).
        let layout = match fix.layout {
            Some(target) => {
                if self.system.set_layout(target) {
                    // Наше переключение не должно выглядеть ручной сменой.
                    self.last_layout = Some(target);
                    Some(target)
                } else {
                    log::warn!("подсказка: не удалось переключить раскладку на {target:?}");
                    None
                }
            }
            None => self.known_layout(),
        };
        unsafe {
            self.post_backspaces(fix.backspaces);
            match layout {
                Some(l) => self.post_text(&fix.text, l),
                None => self.post_unicode(&fix.text),
            }
        }
        self.predictor.forget_last();
        log::info!("Режим печати: подсказка применена");
    }

    /// Хоткей конвертации: при активном выделении — конвертация всего
    /// выделенного текста (Punto-стиль), иначе — последнего слова.
    /// AX-обмен в колбэке тапа недопустим (синхронный обмен тормозит печать),
    /// поэтому работа планируется one-shot таймером main run loop.
    fn request_convert(&mut self) {
        self.scripts = Default::default();
        if self.mixed_check.is_some() || self.pending_word.is_some() {
            self.cancel_pending_input();
        }
        self.hide_suggest_panel();
        if !self.convert_timer.is_null() || self.clip.is_some() {
            return; // работа с выделением уже идёт
        }
        self.pending_tap = TapKind::Convert;
        if self.arm_convert_timer(CONVERT_DELAY, 0.0) {
            return;
        }
        self.convert_selection_or_word();
    }

    /// Хоткей вариантов замены (тап Ctrl): попап с вариантами для
    /// выделенного слова — конвертация раскладки и исправления опечаток.
    fn request_suggest(&mut self) {
        if !self.convert_timer.is_null() || self.clip.is_some() {
            return; // работа с выделением уже идёт
        }
        // Повторный тап при открытом попапе просто обновит варианты.
        self.pending_tap = TapKind::Suggest;
        if self.arm_convert_timer(CONVERT_DELAY, 0.0) {
            return;
        }
        self.suggest_for_selection();
    }

    /// Создаёт таймер конвертации (`interval == 0` — one-shot) и добавляет
    /// в main run loop. `false` — создать не удалось (конвертация выполняется
    /// синхронно вызывающим).
    fn arm_convert_timer(&mut self, fire_delay: f64, interval: f64) -> bool {
        if !self.convert_timer.is_null() {
            return true;
        }
        let info = self as *const TypingPipeline as *mut core::ffi::c_void;
        let context = ffi::CFRunLoopTimerContext {
            version: 0,
            info,
            retain: None,
            release: None,
            copyDescription: None,
        };
        let timer = unsafe {
            ffi::CFRunLoopTimerCreate(
                core::ptr::null_mut(),
                ffi::CFAbsoluteTimeGetCurrent() + fire_delay,
                interval,
                0,
                0,
                convert_timer_callback,
                &context,
            )
        };
        if timer.is_null() {
            return false;
        }
        unsafe {
            ffi::CFRunLoopAddTimer(ffi::CFRunLoopGetMain(), timer, ffi::kCFRunLoopCommonModes);
        }
        self.convert_timer = timer;
        true
    }

    /// Останавливает и освобождает таймер конвертации.
    fn cancel_pending_input(&mut self) {
        self.undo_pending = false;
        self.pending_word = None;
        self.mixed_apply = None;
        self.mixed_check = None;
        // Не прерываем восстановление буфера после уже выполненной вставки.
        if !self.convert_timer.is_null()
            && !matches!(self.clip.as_ref().map(|c| &c.phase), Some(ClipPhase::Paste))
        {
            self.stop_convert_timer();
            self.clip = None;
        }
    }

    fn stop_convert_timer(&mut self) {
        if self.convert_timer.is_null() {
            return;
        }
        unsafe {
            ffi::CFRunLoopTimerInvalidate(self.convert_timer);
            ffi::CFRelease(self.convert_timer as ffi::CFTypeRef);
        }
        self.convert_timer = core::ptr::null_mut();
    }

    /// Срабатывание таймера конвертации (main run loop, вне колбэка тапа).
    fn on_convert_timer(&mut self) {
        if let Some(pid) = self.mixed_check.take() {
            self.check_mixed(pid);
            return;
        }
        if let Some((pid, expected, replacement)) = self.mixed_apply.take() {
            if !self.excluded
                && !self.filtered
                && self.system.frontmost_pid() == Some(pid)
                && crate::macos::system::ax_prefix(pid)
                    .is_some_and(|p| verified_suffix(&p, &expected))
                && self.system.frontmost_pid() == Some(pid)
            {
                unsafe {
                    self.post_backspaces(expected.chars().count());
                    self.post_unicode(&replacement);
                }
                self.predictor.forget_last();
            }
            return;
        }
        if std::mem::take(&mut self.undo_pending) {
            if let Some((pid, original, fixed)) = self.undo.take() {
                if self.autocorrect
                    && !self.excluded
                    && self.system.frontmost_pid() == Some(pid)
                    && crate::macos::system::ax_prefix(pid)
                        .is_some_and(|p| verified_suffix(&p, &fixed))
                    && self.system.frontmost_pid() == Some(pid)
                {
                    unsafe {
                        self.post_backspaces(fixed.chars().count());
                        self.post_unicode(&original);
                    }
                    self.predictor.forget_last();
                }
            }
            return;
        }
        if let Some((word, layout, pid)) = self.pending_word.take() {
            if !self.excluded && self.system.frontmost_pid() == Some(pid) {
                self.maybe_suggest(&word, layout, pid);
            }
            return;
        }
        if self.clip.is_some() {
            self.on_clip_poll();
            return;
        }
        // Первый (отложенный) выстрел: работа по тапнутому хоткею.
        match self.pending_tap {
            TapKind::Convert => self.convert_selection_or_word(),
            TapKind::Suggest => self.suggest_for_selection(),
        }
    }

    /// Конвертация выделения; при отсутствии выделения — последнего слова.
    fn convert_selection_or_word(&mut self) {
        if self.convert_selection() {
            self.previous_conversion = None;
            return;
        }
        if self.start_clip_convert(ClipPurpose::Convert) {
            return;
        }
        self.convert_last_word();
    }

    /// Конвертация выделенного текста в другую раскладку: читаем выделение
    /// через AX, конвертируем посимвольно и вводим поверх (набор заменяет
    /// выделение — без буфера обмена). `true` — выделение сконвертировано.
    fn convert_selection(&mut self) -> bool {
        if self.excluded {
            return false;
        }
        let Some(pid) = self.system.frontmost_pid() else {
            return false;
        };
        let Some(selected) = ax_selected_text(pid) else {
            log::debug!("выделение: недоступно через AX — пробую буфер обмена");
            return false;
        };
        let chars = selected.chars().count();
        if chars > MAX_SELECTION_CHARS {
            log::debug!("выделение: слишком длинное ({chars} символов), пропускаю");
            return false;
        }
        self.apply_converted(
            &selected,
            &format!("хоткей: конвертация выделения ({chars} симв.)"),
        )
    }

    /// Запускает работу с выделением через буфер обмена (для приложений,
    /// где AX выделение не отдаёт: Terminal, Electron и т.п.): Cmd+C → ждём
    /// смену буфера → действие по цели ([`ClipPurpose`]) → восстановление
    /// буфера. `true` — конвейер запущен (завершится асинхронно).
    fn start_clip_convert(&mut self, purpose: ClipPurpose) -> bool {
        if self.clip.is_some() || self.excluded {
            return false;
        }
        let Some(count) = pasteboard::change_count() else {
            log::debug!("выделение: буфер обмена недоступен");
            return false;
        };
        self.clip = Some(ClipConvert {
            phase: ClipPhase::Copy,
            purpose,
            old_string: pasteboard::string(),
            old_count: count,
            our_count: count,
            deadline: Instant::now() + CLIP_COPY_TIMEOUT,
        });
        unsafe { self.post_cmd_key(codes::KEY_C) };
        if !self.arm_convert_timer(CLIP_POLL_INTERVAL, CLIP_POLL_INTERVAL) {
            self.clip = None;
            return false;
        }
        log::info!("выделение: копирую через буфер обмена (Cmd+C)");
        true
    }

    /// Очередной опрос буферного конвейера: фаза Copy — ждём содержимое
    /// выделения; фаза Paste — ждём вставки и восстанавливаем буфер.
    fn on_clip_poll(&mut self) {
        let Some(clip) = self.clip.take() else {
            self.stop_convert_timer();
            return;
        };
        match clip.phase {
            ClipPhase::Copy => {
                let count = pasteboard::change_count().unwrap_or(clip.old_count);
                if count != clip.old_count {
                    match clip.purpose {
                        ClipPurpose::Convert => self.on_clip_copied_convert(clip, count),
                        ClipPurpose::Suggest => self.on_clip_copied_suggest(clip, count),
                    }
                } else if Instant::now() >= clip.deadline {
                    self.stop_convert_timer();
                    if clip.purpose == ClipPurpose::Convert {
                        // Буфер не изменился — выделения нет: обычная
                        // конвертация последнего слова (поведение Option-тапа).
                        log::info!("выделение: буфер не изменился — нет выделения");
                        self.convert_last_word();
                    } else {
                        // Варианты замены без выделения — делать нечего.
                        // Важно: НЕ фолбэкаемся на конвертацию слова, иначе
                        // тап Ctrl вел бы себя как тап Option.
                        log::debug!("подсказка: буфер не изменился — нет выделения");
                    }
                } else {
                    self.clip = Some(clip);
                }
            }
            ClipPhase::Paste => {
                if Instant::now() >= clip.deadline {
                    // Восстанавливаем прежний буфер, если после нашей записи
                    // (или копирования выделения) туда больше ничего не писали.
                    if let Some(old) = clip.old_string {
                        if pasteboard::change_count() == Some(clip.our_count) {
                            pasteboard::set_string(&old);
                            log::debug!("выделение: буфер обмена восстановлен");
                        }
                    }
                    self.stop_convert_timer();
                } else {
                    self.clip = Some(clip);
                }
            }
        }
    }

    /// Буфер изменился при цели Convert: конвертируем скопированное,
    /// записываем обратно и вставляем.
    fn on_clip_copied_convert(&mut self, mut clip: ClipConvert, count: isize) {
        self.previous_conversion = None;
        let copied = pasteboard::string();
        let Some((converted, target)) = copied.as_deref().and_then(|s| self.converter.convert(s))
        else {
            // Выделение есть, но конвертировать нечего; backspace
            // последнего слова разрушил бы выделение — выходим.
            log::debug!("выделение: конвертировать нечего");
            self.stop_convert_timer();
            return;
        };
        if !pasteboard::set_string(&converted) {
            log::warn!("выделение: не удалось записать буфер обмена");
            self.stop_convert_timer();
            return;
        }
        clip.our_count = pasteboard::change_count().unwrap_or(count);
        clip.phase = ClipPhase::Paste;
        clip.deadline = Instant::now() + CLIP_RESTORE_DELAY;
        // В терминалах Cmd+V вставляет в позицию каретки, игнорируя
        // выделение (в отличие от текстовых редакторов), — сначала удаляем
        // выделение Backspace. Если приложение сняло выделение при
        // копировании (редкая экзотика), пострадает один символ перед
        // кареткой — поэтому список терминалов, а не все приложения
        // буферного пути.
        let is_terminal = self
            .current_app
            .as_ref()
            .is_some_and(|(id, name)| is_terminal_like(id, name));
        if is_terminal {
            unsafe { self.post_backspaces(1) };
        }
        unsafe { self.post_cmd_key(codes::KEY_V) };
        if !self.system.set_layout(target) {
            log::warn!("выделение: не удалось переключить раскладку на {target:?}");
        }
        // Наше переключение не должно выглядеть ручной сменой.
        self.last_layout = Some(target);
        self.predictor.forget_last();
        log::info!(
            "хоткей: конвертация выделения через буфер ({}) -> {target:?}",
            converted.chars().count()
        );
        self.clip = Some(clip);
    }

    /// Буфер изменился при цели Suggest: показываем попап вариантов для
    /// скопированного слова и переходим к восстановлению буфера (без вставки).
    fn on_clip_copied_suggest(&mut self, mut clip: ClipConvert, count: isize) {
        self.previous_conversion = None;
        let copied = pasteboard::string();
        if let Some(word) = copied.as_deref() {
            self.show_word_suggestions(word);
        }
        // Буфер сейчас содержит копию выделения — восстанавливаем прежний.
        clip.our_count = pasteboard::change_count().unwrap_or(count);
        clip.phase = ClipPhase::Paste;
        clip.deadline = Instant::now() + CLIP_RESTORE_DELAY;
        self.clip = Some(clip);
    }

    /// Конвертирует `selected` и вводит поверх выделения; общая часть
    /// AX-пути. `label` — для журнала. `true` — сконвертировано.
    fn apply_converted(&mut self, selected: &str, label: &str) -> bool {
        let Some((converted, target)) = self.converter.convert(selected) else {
            log::debug!("выделение: конвертировать нечего");
            return false;
        };
        // Раскладка до набора: keycode-события переводятся приложением
        // по текущей раскладке (см. `post_text`).
        unsafe {
            if self.system.set_layout(target) {
                self.post_text(&converted, target);
            } else {
                log::warn!("выделение: не удалось переключить раскладку на {target:?}");
                self.post_unicode(&converted);
            }
        }
        // Наше переключение не должно выглядеть ручной сменой.
        self.last_layout = Some(target);
        self.predictor.forget_last();
        log::info!("{label} -> {target:?}");
        true
    }

    /// Хоткей вариантов замены: попап с вариантами для выделенного слова.
    fn suggest_for_selection(&mut self) {
        if self.excluded {
            return;
        }
        let Some(pid) = self.system.frontmost_pid() else {
            return;
        };
        let Some(selected) = ax_selected_text(pid) else {
            log::debug!("подсказка: выделение недоступно через AX — пробую буфер обмена");
            self.start_clip_convert(ClipPurpose::Suggest);
            return;
        };
        self.show_word_suggestions(&selected);
    }
    /// Показывает попап вариантов замены для слова: конвертация раскладки
    /// (если другой вид — словарное слово) и исправления опечаток.
    /// Рецепты заменяют активное выделение (backspace при выделении удаляет
    /// его целиком). `false` — вариантов нет.
    fn show_word_suggestions(&mut self, selected: &str) -> bool {
        // Отдельное слово: пробельные и фразовые выделения не подсказываем,
        // обрамляющую пунктуацию («мама,», «"сын"») отрезаем.
        let word = selected.trim().trim_matches(|c: char| !c.is_alphabetic());
        if word.chars().count() < 2 || word.chars().any(char::is_whitespace) {
            log::debug!("подсказка: выделение не похоже на слово");
            return false;
        }
        let current = self.current_layout();
        let other = self.converter.convert(word).map(|(t, _)| t);
        // Явный запрос пользователя: порог длины ниже автопопапа,
        // спеллчек принудительно включён.
        let cfg = SpellConfig {
            enabled: true,
            min_chars: 2,
            ..self.spell.clone()
        };
        let mut sugg = spell::suggestions(self.predictor.langs(), word, other.as_deref(), &cfg);
        // Явный запрос на ЛЮБОМ слове: если спеллчеку нечего предложить,
        // показываем хотя бы вариант конвертации раскладки.
        if sugg.is_empty() {
            if let Some((converted, _)) = self.converter.convert(word) {
                sugg.push(crate::spell::Suggestion {
                    text: converted,
                    freq: 0,
                    kind: SuggestionKind::Layout,
                });
            }
        }
        if sugg.is_empty() {
            log::debug!("подсказка: вариантов для слова нет");
            return false;
        }
        let layout_target = match current {
            Layout::En => Some(Layout::Ru),
            Layout::Ru => Some(Layout::En),
            Layout::Other => None,
        };
        self.pending_fixes = sugg
            .iter()
            .map(|s| SuggestFix {
                backspaces: 1, // при активном выделении удаляет выделение целиком
                text: s.text.clone(),
                layout: (s.kind == SuggestionKind::Layout)
                    .then_some(layout_target)
                    .flatten(),
            })
            .collect();
        let labels: Vec<String> = sugg
            .iter()
            .enumerate()
            .map(|(i, s)| format!("{}  {}", i + 1, s.text))
            .collect();

        let anchor = self.caret_anchor(0);
        if !self.suggest_panel.show(&labels, anchor) {
            self.hide_suggest_panel();
            return false;
        }
        self.panel_visible = true;
        self.panel_shown_at = Some(Instant::now());
        self.panel_app = self.current_app.clone();
        log::info!(
            "хоткей: варианты замены слова (вариантов: {})",
            labels.len()
        );
        true
    }

    /// Хоткей-конвертация последнего слова в другую раскладку
    /// (с переключением раскладки — как Punto).
    fn convert_last_word(&mut self) {
        if self.excluded {
            return;
        }
        let Some(pid) = self.system.frontmost_pid() else {
            return;
        };
        let previous = self.previous_conversion.take();
        if let Some(prefix) = crate::macos::system::ax_prefix(pid) {
            self.predictor.forget_last();
            let current = self.current_layout();
            let Some((count, text, target)) =
                self.converter
                    .toggle_at_caret(&prefix, current, previous.as_ref())
            else {
                return;
            };
            if self.system.frontmost_pid() != Some(pid) {
                return;
            }
            // Safety: delete only the verified suffix of the focused field.
            unsafe {
                self.post_backspaces(count);
                if self.system.set_layout(target) {
                    self.post_text(&text, target);
                } else {
                    self.post_unicode(&text);
                }
            }
            let original = prefix
                .chars()
                .skip(prefix.chars().count().saturating_sub(count))
                .collect();
            self.previous_conversion = Some((original, text, target));
            self.last_layout = Some(target);
            return;
        }
        // Editors without AX text support: use uninterrupted typing only.
        let current = self.current_layout();
        let target = match current {
            Layout::En => Layout::Ru,
            _ => Layout::En,
        };
        let Some(conv) = self.predictor.convert_last_word(current) else {
            log::debug!("хоткей: конвертировать нечего");
            return;
        };
        unsafe { self.post_backspaces(conv.backspaces) };
        // Раскладка до набора: keycode-события переводятся приложением
        // по текущей раскладке (см. `post_text`).
        unsafe {
            if self.system.set_layout(target) {
                self.post_text(&conv.text, target);
            } else {
                log::warn!("хоткей: не удалось переключить раскладку на {target:?}");
                self.post_unicode(&conv.text);
            }
        }
        // Наше переключение не должно выглядеть ручной сменой.
        self.last_layout = Some(target);
        // Слово остаётся «последним»: повторный тап переключит его обратно
        // (Punto-стиль: y → н → y), а не сделает пустой no-op.
        self.predictor.keep_last_word();
        log::info!("хоткей: конвертация {current:?} -> {target:?}");
    }

    /// Переключение раскладки и ретро-фикс префикса.
    fn apply_switch(&mut self, from: Layout, to: Layout, replacement: &str, typed: usize) {
        if !self.system.set_layout(to) {
            self.previous_conversion = None;
            log::warn!("Режим печати: не удалось переключить раскладку на {to:?}");
            return;
        }
        // Наше переключение не должно выглядеть ручной сменой.
        self.last_layout = Some(to);
        self.scripts.switched(to, self.retro_fix);
        if self.retro_fix {
            unsafe {
                self.post_backspaces(typed);
                self.post_text(replacement, to);
            }
            log::info!("Режим печати: {from:?} -> {to:?} (+ретро-фикс)");
        } else {
            log::info!("Режим печати: {from:?} -> {to:?}");
        }
        if self.sound_switch {
            sound::play_switch();
        }
    }

    /// Текущая раскладка, если это EN/RU (`None` — прочие методы ввода).
    fn known_layout(&mut self) -> Option<Layout> {
        match self.current_layout() {
            l @ (Layout::En | Layout::Ru) => Some(l),
            Layout::Other => None,
        }
    }

    /// Текущая раскладка через TIS.
    fn current_layout(&mut self) -> Layout {
        self.system.current_layout()
    }

    fn manual_allowed(&self) -> bool {
        !self.excluded
            && crate::config::manual_enabled(
                self.only_listed,
                self.filtered,
                self.extras.allow_manual,
            )
    }
    fn hotkey_matches(&self, keycode: u8) -> bool {
        if self.hotkey.key != Some(keycode) {
            return false;
        }
        mods_match(self.hotkey.mods, self.flags)
    }

    fn suggest_hotkey_matches(&self, keycode: u8) -> bool {
        if self.suggest_hotkey.key != Some(keycode) {
            return false;
        }
        mods_match(self.suggest_hotkey.mods, self.flags)
    }

    /// Какой хоткей «тап модификатора» точно совпадает с флагами (`None` — ни один).
    fn matching_mod_tap(&self, flags: ffi::CGEventFlags) -> Option<TapKind> {
        if self.hotkey.is_mod_only() && mods_match(self.hotkey.mods, flags) {
            return Some(TapKind::Convert);
        }
        if self.suggest_hotkey.is_mod_only() && mods_match(self.suggest_hotkey.mods, flags) {
            return Some(TapKind::Suggest);
        }
        None
    }

    /// Обработка flagsChanged: трекинг модификаторов и хоткеи «тап
    /// модификатора» — срабатывают на чистом отпускании (без других клавиш).
    fn on_flags_changed(&mut self, event: ffi::CGEventRef) -> ffi::CGEventRef {
        let prev = self.flags;
        let cur = unsafe { ffi::CGEventGetFlags(event) };
        self.flags = cur;
        let matched = self.matching_mod_tap(cur);
        if !self.manual_allowed() {
            self.mod_tap_armed = None;
        } else if let Some(kind) = advance_tap(&mut self.mod_tap_armed, prev, cur, matched) {
            match kind {
                TapKind::Convert => self.request_convert(),
                TapKind::Suggest => self.request_suggest(),
            }
        }
        event
    }

    /// Backspace × n (keyDown/keyUp пары) через tagged source.
    ///
    /// # Safety
    /// Постинг событий; source создан в `install`.
    unsafe fn post_backspaces(&self, n: usize) {
        for _ in 0..n {
            for &down in &[true, false] {
                let ev = ffi::CGEventCreateKeyboardEvent(
                    self.posting_source,
                    u16::from(codes::BACKSPACE),
                    down,
                );
                if !ev.is_null() {
                    // Флаги — строго нулевые: созданное событие наследует
                    // текущее состояние модификаторов источника (наш же
                    // Cmd+C в буферном конвейере, зажатый пользователем
                    // хоткей), а Cmd+Backspace в приложениях — правка.
                    ffi::CGEventSetFlags(ev, 0);
                    ffi::CGEventPost(ffi::KCG_SESSION_EVENT_TAP, ev);
                    ffi::CFRelease(ev as ffi::CFTypeRef);
                }
            }
        }
    }

    /// Ввод строки посимвольным набором на раскладке `layout`.
    ///
    /// Приложения вроде gpui/Zed игнорируют unicode-строку синтетического
    /// события и вычисляют символ из кода клавиши по текущей раскладке —
    /// одно unicode-событие на всю строку вставляет там один неверный
    /// символ. Поэтому каждый символ ищется в таблице раскладки (код +
    /// shift) и постится отдельной парой keyDown/keyUp — как настоящая
    /// печать; в событие пишется и сам символ (для приложений, читающих
    /// `characters`). Символы без клавиши в таблицах — unicode-событием.
    /// Раскладка `layout` должна быть уже выбрана в системе.
    ///
    /// # Safety
    /// Постинг событий; source создан в `install`.
    unsafe fn post_text(&self, text: &str, layout: Layout) {
        for ch in text.chars() {
            match self.keymap.keycode_for(layout, ch) {
                Some((code, shift)) => self.post_key_char(code, shift, ch),
                None => self.post_unicode(&ch.to_string()),
            }
        }
    }

    /// Пара keyDown/keyUp одной клавиши (+Shift при необходимости); в
    /// событие пишется и сам символ — для приложений, читающих unicode-строку.
    ///
    /// # Safety
    /// Постинг событий; source создан в `install`.
    unsafe fn post_key_char(&self, keycode: u8, shift: bool, ch: char) {
        let flags = if shift { ffi::KCG_FLAG_SHIFT } else { 0 };
        let mut units = [0u16; 2]; // char занимает не более 2 UTF-16 единиц
        ch.encode_utf16(&mut units);
        for &down in &[true, false] {
            let ev = ffi::CGEventCreateKeyboardEvent(self.posting_source, u16::from(keycode), down);
            if ev.is_null() {
                continue;
            }
            // Флаги выставляются всегда: событие без SetFlags унаследовало
            // бы текущие модификаторы источника (Cmd/Cmd+C конвейера, зажатые
            // хоткеи) — буква превратилась бы в Cmd+клавишу (Cmd+W и т.п.).
            ffi::CGEventSetFlags(ev, flags);
            ffi::CGEventKeyboardSetUnicodeString(ev, ch.len_utf16(), units.as_ptr());
            ffi::CGEventPost(ffi::KCG_SESSION_EVENT_TAP, ev);
            ffi::CFRelease(ev as ffi::CFTypeRef);
        }
    }

    /// Unicode-событие (вся строка одним keyDown/keyUp) — фолбек для
    /// символов, которым нет клавиши в раскладке, и для случаев, когда
    /// целевую раскладку выбрать не удалось. Длинные строки режутся
    /// на куски по ~20 UTF-16 единиц.
    ///
    /// # Safety
    /// Постинг событий; source создан в `install`.
    unsafe fn post_unicode(&self, text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        for chunk in units.chunks(UNICODE_CHUNK) {
            for &down in &[true, false] {
                let ev = ffi::CGEventCreateKeyboardEvent(self.posting_source, 0, down);
                if ev.is_null() {
                    continue;
                }
                // Как и в post_key_char: флаги только свои, без наследования
                // состояния модификаторов источника.
                ffi::CGEventSetFlags(ev, 0);
                ffi::CGEventKeyboardSetUnicodeString(ev, chunk.len(), chunk.as_ptr());
                ffi::CGEventPost(ffi::KCG_SESSION_EVENT_TAP, ev);
                ffi::CFRelease(ev as ffi::CFTypeRef);
            }
        }
    }

    /// Нажатие клавиши с Cmd (Cmd+C / Cmd+V) — пара keyDown/keyUp.
    ///
    /// # Safety
    /// Постинг событий; source создан в `install`.
    unsafe fn post_cmd_key(&self, keycode: u8) {
        for &down in &[true, false] {
            let ev = ffi::CGEventCreateKeyboardEvent(self.posting_source, u16::from(keycode), down);
            if ev.is_null() {
                continue;
            }
            ffi::CGEventSetFlags(ev, ffi::KCG_FLAG_COMMAND);
            ffi::CGEventPost(ffi::KCG_SESSION_EVENT_TAP, ev);
            ffi::CFRelease(ev as ffi::CFTypeRef);
        }
    }

    /// `true` — идёт буферный конвейер конвертации выделения: он временно
    /// пишет в буфер обмена свои промежуточные значения, история буфера
    /// такие записи сохранять не должна.
    pub fn clip_busy(&self) -> bool {
        self.clip.is_some()
    }
}

impl Drop for TypingPipeline {
    fn drop(&mut self) {
        // Null-гарды: в путях ошибки install() часть ресурсов могла быть
        // не создана — освобождаем только существующие (CFRelease(NULL)
        // падает, а CFRunLoopRemoveSource с NULL просто недопустима).
        unsafe {
            if !self.convert_timer.is_null() {
                ffi::CFRunLoopTimerInvalidate(self.convert_timer);
                ffi::CFRelease(self.convert_timer as ffi::CFTypeRef);
            }
            if !self.tap_source.is_null() {
                ffi::CFRunLoopRemoveSource(
                    ffi::CFRunLoopGetMain(),
                    self.tap_source,
                    ffi::kCFRunLoopCommonModes,
                );
                ffi::CFRelease(self.tap_source as ffi::CFTypeRef);
            }
            if !self.tap_port.is_null() {
                ffi::CGEventTapEnable(self.tap_port, false);
                ffi::CFRelease(self.tap_port as ffi::CFTypeRef);
            }
            if !self.posting_source.is_null() {
                ffi::CFRelease(self.posting_source as ffi::CFTypeRef);
            }
        }
    }
}

/// Колбэк таймера конвертации (C ABI). One-shot (interval == 0) — отложенный
/// старт: снимаем таймер, возвращаем владение и выполняем запланированную
/// работу (`pending_tap`: конвертация или варианты). Повторяющийся — опрос
/// буферного конвейера: таймер продолжает тикать, остановит его сам
/// `on_clip_poll` через поле `convert_timer`.
extern "C" fn convert_timer_callback(timer: ffi::CFRunLoopTimerRef, info: *mut core::ffi::c_void) {
    if info.is_null() {
        return;
    }
    // Safety: указатель валиден, пока жив TypingPipeline (main-поток).
    let pipeline: &mut TypingPipeline = unsafe { &mut *(info as *mut TypingPipeline) };
    let one_shot = unsafe { ffi::CFRunLoopTimerGetInterval(timer) } == 0.0;
    if one_shot {
        pipeline.convert_timer = core::ptr::null_mut();
        unsafe {
            ffi::CFRunLoopTimerInvalidate(timer);
            ffi::CFRelease(timer as ffi::CFTypeRef);
        }
    }
    // Обе ветки идут через диспетчер: one-shot — работа по pending_tap
    // (конвертация ИЛИ варианты), повторяющийся — опрос буфера.
    pipeline.on_convert_timer();
}

/// Колбэк тапа (C ABI): быстрый, без блокировок; событие не меняем.
extern "C" fn tap_callback(
    _proxy: ffi::CGEventTapProxy,
    event_type: u32,
    event: ffi::CGEventRef,
    user_info: *mut core::ffi::c_void,
) -> ffi::CGEventRef {
    if user_info.is_null() || event.is_null() {
        return event;
    }
    // Safety: указатель валиден, пока жив TypingPipeline (main-поток).
    let pipeline: &mut TypingPipeline = unsafe { &mut *(user_info as *mut TypingPipeline) };
    match event_type {
        ffi::KCG_EVENT_TAP_DISABLED_BY_TIMEOUT | ffi::KCG_EVENT_TAP_DISABLED_BY_USER_INPUT => {
            // Secure Input/таймаут: молчаливо поднимаем тап обратно.
            unsafe { ffi::CGEventTapEnable(pipeline.tap_port, true) };
            core::ptr::null_mut()
        }
        LEFT_MOUSE_DOWN => {
            pipeline.undo = None;
            pipeline.last_space = false;
            pipeline.code.reset();
            pipeline.scripts = Default::default();
            if pipeline.panel_visible && !pipeline.suggest_panel.contains_mouse() {
                pipeline.hide_suggest_panel();
            }
            pipeline.previous_conversion = None;
            pipeline.cancel_pending_input();
            pipeline.predictor.forget_last();
            pipeline.mod_tap_armed = None;
            event
        }
        ffi::KCG_EVENT_KEY_DOWN => pipeline.on_key_down(event),
        ffi::KCG_EVENT_FLAGS_CHANGED => pipeline.on_flags_changed(event),
        _ => event,
    }
}

fn spelling_candidates(
    langs: &crate::predictor::LangPair,
    typed: &str,
    other: Option<&str>,
    cfg: &SpellConfig,
    auto: bool,
) -> Vec<spell::Suggestion> {
    let mut search = cfg.clone();
    // Лимит отображения 1 не должен скрывать неоднозначность исправления.
    if auto {
        search.max_suggestions = search.max_suggestions.max(2);
    }
    spell::suggestions(langs, typed, other, &search)
}

fn unique_typo(items: &[spell::Suggestion]) -> bool {
    matches!(items, [s] if s.kind == SuggestionKind::Typo)
}

fn verified_suffix(prefix: &str, expected: &str) -> bool {
    prefix
        .strip_suffix(expected)
        .is_some_and(|before| before.is_empty() || before.ends_with(char::is_whitespace))
}

/// Проекция Config → настройки предиктора.
fn predictor_cfg(config: &Config) -> PredictorConfig {
    PredictorConfig {
        min_prefix: config.min_prefix_chars.max(2),
        switch_threshold: config.switch_threshold.max(1.0),
        ngram_weight: crate::predictor::PredictorConfig::default().ngram_weight,
        enabled: config.typing_detect,
    }
}

/// Проекция Config → настройки спеллчека.
fn spell_cfg(config: &Config) -> SpellConfig {
    SpellConfig {
        enabled: config.spell_suggest,
        min_chars: config.spell_min_chars.max(1),
        // Выбор в попапе — цифры 1–9, больше и не показать.
        max_suggestions: config.spell_max_suggestions.clamp(1, 9),
    }
}

/// Индекс варианта по коду цифровой клавиши верхнего ряда (1..=9 → 0..=8).
fn digit_index(keycode: u8) -> Option<usize> {
    match keycode {
        0x12 => Some(0), // 1
        0x13 => Some(1), // 2
        0x14 => Some(2), // 3
        0x15 => Some(3), // 4
        0x17 => Some(4), // 5
        0x16 => Some(5), // 6
        0x1A => Some(6), // 7
        0x1C => Some(7), // 8
        0x19 => Some(8), // 9
        _ => None,
    }
}

/// Точное совпадение набора модификаторов с флагами события.
fn mods_match(m: HotkeyMods, f: ffi::CGEventFlags) -> bool {
    (f & ffi::KCG_FLAG_CONTROL != 0) == m.ctrl
        && (f & ffi::KCG_FLAG_SHIFT != 0) == m.shift
        && (f & ffi::KCG_FLAG_OPTION != 0) == m.option
        && (f & ffi::KCG_FLAG_COMMAND != 0) == m.cmd
}

/// Взводим сочетание только при нажатии, а не при отпускании части
/// другого сочетания. Ctrl+Shift отпускают по одной клавише, в любом порядке.
fn advance_tap(
    armed: &mut Option<TapKind>,
    previous: u64,
    current: u64,
    matched: Option<TapKind>,
) -> Option<TapKind> {
    let mask =
        ffi::KCG_FLAG_CONTROL | ffi::KCG_FLAG_OPTION | ffi::KCG_FLAG_COMMAND | ffi::KCG_FLAG_SHIFT;
    let prev = previous & mask;
    let cur = current & mask;
    if cur & !prev != 0 {
        *armed = matched;
    } else if cur == 0 && prev != 0 {
        return armed.take();
    }
    None
}

/// Является ли активное приложение нами самими (диалог настроек):
/// по bundle id, отображаемому имени или имени нашего бинарника.
fn is_own_app(app_id: &str, app_name: &str, own_exe: Option<&str>) -> bool {
    let own_ids = ["smartswitcher", "ru.dimka.smartswitcher"];
    if own_ids.iter().any(|n| app_id.eq_ignore_ascii_case(n)) {
        return true;
    }
    if app_name.eq_ignore_ascii_case("Smartswitcher") {
        return true;
    }
    own_exe.is_some_and(|exe| app_name.eq_ignore_ascii_case(exe))
}

/// Терминалы: Cmd+V вставляет в позицию каретки, не заменяя выделение,
/// поэтому буферному пути нужен Backspace перед вставкой. Определяем по
/// характерным частям bundle id / имени (регистр не важен).
fn is_terminal_like(app_id: &str, app_name: &str) -> bool {
    const MARKS: [&str; 8] = [
        "terminal",
        "iterm",
        "kitty",
        "alacritty",
        "wezterm",
        "warp",
        "hyper",
        "ghostty",
    ];
    let id = app_id.to_ascii_lowercase();
    let name = app_name.to_lowercase();
    MARKS.iter().any(|m| id.contains(m) || name.contains(m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_pair_fires_once_when_last_key_is_released() {
        let ctrl = ffi::KCG_FLAG_CONTROL;
        let shift = ffi::KCG_FLAG_SHIFT;
        for remaining in [ctrl, shift] {
            let mut armed = None;
            let convert = Some(TapKind::Convert);
            assert_eq!(advance_tap(&mut armed, 0, ctrl, None), None);
            assert_eq!(advance_tap(&mut armed, ctrl, ctrl | shift, convert), None);
            assert_eq!(advance_tap(&mut armed, ctrl | shift, remaining, None), None);
            assert_eq!(advance_tap(&mut armed, remaining, 0, None), convert);
            assert_eq!(advance_tap(&mut armed, 0, 0, None), None);
        }
    }

    #[test]
    fn releasing_extra_modifiers_does_not_trigger_conversion() {
        let mut armed = None;
        let opt = ffi::KCG_FLAG_OPTION;
        let both = opt | ffi::KCG_FLAG_SHIFT;
        advance_tap(&mut armed, 0, opt, Some(TapKind::Convert));
        advance_tap(&mut armed, opt, both, None);
        advance_tap(&mut armed, both, opt, Some(TapKind::Convert));
        assert_eq!(advance_tap(&mut armed, opt, 0, None), None);
    }

    #[test]
    fn own_app_detection() {
        assert!(is_own_app("ru.dimka.smartswitcher", "Smartswitcher", None));
        assert!(is_own_app("smartswitcher", "whatever", None));
        assert!(is_own_app(
            "com.apple.Terminal",
            "smartswitcher",
            Some("smartswitcher")
        ));
        assert!(!is_own_app(
            "com.apple.Terminal",
            "Terminal",
            Some("smartswitcher")
        ));
        assert!(!is_own_app(
            "com.apple.Safari",
            "Safari",
            Some("smartswitcher")
        ));
    }

    #[test]
    fn terminal_like_detection() {
        assert!(is_terminal_like("com.apple.Terminal", "Terminal"));
        assert!(is_terminal_like("com.googlecode.iterm2", "iTerm2"));
        assert!(is_terminal_like("net.kovidgoyal.kitty", "kitty"));
        assert!(is_terminal_like("io.alacritty", "Alacritty"));
        assert!(is_terminal_like("dev.warp.Warp-Stable", "Warp"));
        assert!(is_terminal_like("com.mitchellh.ghostty", "Ghostty"));
        // Редакторы и браузеры — не терминалы.
        assert!(!is_terminal_like("com.apple.TextEdit", "TextEdit"));
        assert!(!is_terminal_like("com.google.Chrome", "Chrome"));
        assert!(!is_terminal_like(
            "com.microsoft.VSCode",
            "Visual Studio Code"
        ));
        // «Terminal» внутри чужого имени не должен проходить по пустой строке.
        assert!(!is_terminal_like("", ""));
    }

    #[test]
    fn hotkey_mod_matching() {
        // Проверка сравнения модификаторов через flags.
        let hk = Hotkey {
            mods: HotkeyMods {
                ctrl: true,
                shift: false,
                option: false,
                cmd: false,
            },
            key: Some(codes::F13),
        };
        let f = ffi::KCG_FLAG_CONTROL;
        assert!(mods_match(hk.mods, f));
        assert!(!mods_match(hk.mods, f | ffi::KCG_FLAG_SHIFT));
        assert!(!mods_match(hk.mods, 0));
    }

    /// Тап модификатора: семантика переходов флагов.
    #[test]
    fn mod_tap_transitions() {
        let hk = Hotkey::default(); // option
        assert!(hk.is_mod_only());
        let opt = ffi::KCG_FLAG_OPTION;

        // нажали option: не точное -> точное => взводится
        assert!(!mods_match(hk.mods, 0));
        assert!(mods_match(hk.mods, opt));
        // добавили cmd: точное -> не точное, option ещё нажат => без триггера
        let extra = opt | ffi::KCG_FLAG_COMMAND;
        assert!(!mods_match(hk.mods, extra));

        // отпустили всё (flags = 0): mods_match уже false, триггер допустим
    }

    #[test]
    fn top_row_digit_keycodes() {
        for (code, idx) in [
            (0x12, 0), // 1
            (0x13, 1), // 2
            (0x14, 2), // 3
            (0x15, 3), // 4
            (0x17, 4), // 5
            (0x16, 5), // 6
            (0x1A, 6), // 7
            (0x1C, 7), // 8
            (0x19, 8), // 9
        ] {
            assert_eq!(digit_index(code), Some(idx));
        }
        // Ноль и не-цифры варианты не выбирают.
        assert_eq!(digit_index(0x1D), None); // 0
        assert_eq!(digit_index(codes::SPACE), None);
        assert_eq!(digit_index(0x53), None); // numpad 1
    }

    #[test]
    fn spell_cfg_clamps() {
        let cfg = Config {
            spell_suggest: false,
            spell_min_chars: 0,
            spell_max_suggestions: 42,
            ..Config::default()
        };
        let s = spell_cfg(&cfg);
        assert!(!s.enabled);
        assert_eq!(s.min_chars, 1);
        assert_eq!(s.max_suggestions, 9);
    }
}

#[cfg(test)]
mod autocorrect_tests {
    use super::*;
    #[test]
    fn display_limit_does_not_make_an_ambiguous_typo_unique() {
        let langs = crate::predictor::LangPair::load_embedded();
        let cfg = SpellConfig {
            max_suggestions: 1,
            ..SpellConfig::default()
        };
        let choices = spelling_candidates(&langs, "кошкя", None, &cfg, true);
        assert_eq!(choices.len(), 2, "{choices:?}");
        assert!(!unique_typo(&choices));
        assert!(unique_typo(&spelling_candidates(
            &langs,
            "орфаграфия",
            None,
            &cfg,
            true
        )));
        assert!(!unique_typo(&[spell::Suggestion {
            text: "hello".into(),
            kind: SuggestionKind::Layout,
            freq: 100
        }]));
    }

    #[test]
    fn only_fix_the_complete_word_immediately_before_the_caret() {
        assert!(verified_suffix("это рабоатет ", "рабоатет "));
        assert!(!verified_suffix("зарабоатет ", "рабоатет "));
        assert!(!verified_suffix("рабоатет а", "рабоатет "));
        assert!(!verified_suffix("рабоатет", "рабоатет "));
    }
}

fn caps_fix(word: &str) -> Option<String> {
    let mut chars = word.chars();
    let first = chars.next()?;
    // Только русские буквы, чтобы не менять сокращения вроде IDs и APIs.
    if matches!(first, 'А'..='Я' | 'Ё') {
        let second = chars.next()?;
        if matches!(second, 'А'..='Я' | 'Ё')
            && !chars.as_str().is_empty()
            && chars.clone().all(|c| matches!(c, 'а'..='я' | 'ё'))
        {
            return Some(format!(
                "{first}{}{rest}",
                second.to_lowercase(),
                rest = chars.as_str()
            ));
        }
        return None;
    }
    if !first.is_lowercase() || word.chars().count() < 3 || !chars.clone().all(char::is_uppercase) {
        return None;
    }
    Some(
        first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
    )
}
#[cfg(test)]
mod extras_tests {
    use super::*;
    #[test]
    fn caps_mistakes() {
        assert_eq!(caps_fix("пРИВЕТ").as_deref(), Some("Привет"));
        assert_eq!(caps_fix("hELLO").as_deref(), Some("Hello"));
        assert_eq!(caps_fix("ПРивет").as_deref(), Some("Привет"));
        assert_eq!(caps_fix("ЁЛка").as_deref(), Some("Ёлка"));
        assert_eq!(caps_fix("ВСё").as_deref(), Some("Всё"));
        for w in [
            "ERP",
            "SQL",
            "APIs",
            "iPhone",
            "Привет",
            "слово",
            "РФ",
            "ПРИВЕТ",
            "ПРИвет",
            "ПРивЕт",
            "ПР1",
        ] {
            assert_eq!(caps_fix(w), None);
        }
    }
    #[test]
    fn options_round_trip() {
        let c=Config::parse("words = ERP, erp, Кодекс\nfix_caps=true\nsingle_space=true\nclip_images=true\nundo_key=f13\nhistory_key=ctrl+shift+v");
        let d = Config::parse(&c.to_file_string());
        assert_eq!(d.words, ["ERP", "Кодекс"]);
        assert!(d.fix_caps && d.single_space && d.clip_images);
        assert_eq!(d.undo_key, Hotkey::parse("f13").unwrap());
        assert_eq!(d.history_key, Hotkey::parse("ctrl+shift+v").unwrap());
        let defaults = Config::default();
        assert!(defaults.fix_caps && !defaults.single_space && defaults.clip_images);
        assert_eq!(defaults.history_key, Hotkey::parse("cmd+shift+v").unwrap());
        assert!(crate::config::shortcut("v").is_none());
    }
}
