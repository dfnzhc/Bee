use gpui::{px, rgb, App, KeyBinding};
use gpui_component::{Theme, ThemeMode};

pub(crate) const CHROME: u32 = 0x202020;
pub(crate) const PANEL: u32 = 0x282828;
pub(crate) const CONTENT: u32 = 0x191919;
pub(crate) const BORDER: u32 = 0x454545;
pub(crate) const CONTROL_BORDER: u32 = 0x747474;
pub(crate) const TEXT: u32 = 0xf0f0f0;
pub(crate) const MUTED: u32 = 0xbcbcbc;
pub(crate) const ACCENT: u32 = 0x8db9ff;
pub(crate) const SELECTED: u32 = 0x243b5a;
pub(crate) const HOVER: u32 = 0x333333;
pub(crate) const WARNING: u32 = 0xf3c58b;
pub(crate) const WARNING_BG: u32 = 0x352b1e;
pub(crate) const ERROR: u32 = 0xffb0a9;
pub(crate) const ERROR_BG: u32 = 0x382626;
pub(crate) const LINEAR_PORT: u32 = 0x78d6e6;
pub(crate) const DISPLAY_PORT: u32 = 0xcebcff;

pub(crate) fn init_theme(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", crate::FocusNext, Some("ProjectConfirmation")),
        KeyBinding::new(
            "shift-tab",
            crate::FocusPrevious,
            Some("ProjectConfirmation"),
        ),
    ]);
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    #[cfg(target_os = "windows")]
    {
        theme.font_family = "Segoe UI".into();
        theme.mono_font_family = "Consolas".into();
    }
    theme.background = rgb(PANEL).into();
    theme.overlay = gpui::rgba(0x000000a6).into();
    theme.foreground = rgb(TEXT).into();
    theme.border = rgb(BORDER).into();
    theme.ring = rgb(ACCENT).into();
    theme.title_bar = rgb(CHROME).into();
    theme.title_bar_border = theme.border;
    theme.tab_bar = rgb(CHROME).into();
    theme.tab = rgb(CHROME).into();
    theme.tab_active = rgb(PANEL).into();
    theme.tab_active_foreground = theme.foreground;
    theme.tab_foreground = rgb(MUTED).into();
    theme.popover = rgb(PANEL).into();
    theme.popover_foreground = theme.foreground;
    theme.accent = rgb(SELECTED).into();
    theme.accent_foreground = theme.foreground;
    theme.muted = rgb(HOVER).into();
    theme.muted_foreground = rgb(MUTED).into();
    theme.input = rgb(CONTROL_BORDER).into();
    theme.caret = rgb(ACCENT).into();
    theme.selection = rgb(SELECTED).into();
    theme.list = rgb(CONTENT).into();
    theme.list_hover = rgb(HOVER).into();
    theme.list_active = rgb(SELECTED).into();
    theme.list_active_border = rgb(ACCENT).into();
    theme.primary = rgb(ACCENT).into();
    theme.primary_hover = rgb(0xa6c8ff).into();
    theme.primary_active = rgb(0x73a6f4).into();
    theme.primary_foreground = rgb(CONTENT).into();
    theme.secondary = rgb(HOVER).into();
    theme.secondary_hover = rgb(0x454545).into();
    theme.secondary_active = rgb(SELECTED).into();
    theme.secondary_foreground = theme.foreground;
    theme.danger = rgb(ERROR).into();
    theme.danger_hover = rgb(0xffbdbd).into();
    theme.danger_active = rgb(0xf79191).into();
    theme.danger_foreground = rgb(CONTENT).into();
    theme.radius = px(4.0);
}
