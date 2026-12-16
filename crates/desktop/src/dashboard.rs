use std::collections::HashMap;
use std::num::NonZeroU32;
use std::sync::OnceLock;

use chrono::{Local, NaiveDate, TimeDelta};
use iced::widget::{
    button, checkbox, column, container, image as iced_image, mouse_area, rich_text, row,
    scrollable, slider, span, text, text_editor, text_input, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use pxpaste_app::ops::DiagnosticsSnapshot;
use pxpaste_core::ai_tasks::AiTaskKind;
use pxpaste_core::document::WindowCandidate;
use pxpaste_core::geometry::{LogicalRect, RegionHistoryEntry};
use pxpaste_core::pin::{HistoryEntry, PinContent, PinGroup, PinItem};
use pxpaste_core::settings::{AppSettings, ExportFormat};
use pxpaste_core::storage::HistoryCleanupPlan;
use pxpaste_core::sync::SyncMergeResult;
use pxpaste_media::barcode::{BarcodeFormatInfo, DecodedBarcode};
use pxpaste_media::exporters::{
    FormulaConversions, StructuredDocument, TableDocument, TranslationDocument,
};
use pxpaste_media::pdf::PdfPagePreset;
use pxpaste_media::recorder::RecordingSegmentManifest;
use pxpaste_platform::{PermissionState, TtsVoiceInfo};

use crate::hotkeys::{CaptureShortcutStatus, HotkeyAction};
use crate::i18n::{is_en, tr};
use crate::theme_ui::{is_light_mode, palette};
use crate::updates::Status as UpdateStatus;

const HISTORY_PAGE_SIZE: usize = 12;
pub const DEVELOPER_PROFILE_URL: &str = "https://github.com/billguocs";
const DEVELOPER_NAME: &str = "billguocs";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoryDate {
    #[default]
    All,
    Today,
    Yesterday,
    LastSevenDays,
    LastThirtyDays,
}

impl HistoryDate {
    fn includes(self, date: NaiveDate, today: NaiveDate) -> bool {
        let age = today.signed_duration_since(date);
        match self {
            Self::All => true,
            Self::Today => age == TimeDelta::zero(),
            Self::Yesterday => age == TimeDelta::days(1),
            Self::LastSevenDays => (TimeDelta::zero()..TimeDelta::days(7)).contains(&age),
            Self::LastThirtyDays => (TimeDelta::zero()..TimeDelta::days(30)).contains(&age),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoryKind {
    #[default]
    All,
    Screenshot,
    Longshot,
}

impl HistoryKind {
    fn includes(self, action: &str) -> bool {
        match self {
            Self::All => true,
            Self::Screenshot => matches!(action, "copy" | "pin" | "save"),
            Self::Longshot => action.starts_with("longshot_"),
        }
    }
}

fn matching_history(
    history: &[HistoryEntry],
    date: HistoryDate,
    kind: HistoryKind,
    today: NaiveDate,
) -> Vec<usize> {
    history
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            kind.includes(&entry.action)
                && (date == HistoryDate::All
                    || date.includes(entry.created_at.with_timezone(&Local).date_naive(), today))
        })
        .map(|(index, _)| index)
        .collect()
}

pub fn history_scroll_id() -> iced::widget::Id {
    iced::widget::Id::new("capture-history-results")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashboardTab {
    Overview,
    Pins,
    History,
    Studio,
    Tools,
    Settings,
    About,
}

#[derive(Debug, Clone)]
pub enum DashboardMessage {
    SelectTab(DashboardTab),
    Refresh,
    QuickToggleLanguage,
    SetLanguage(String),
    OpenDeveloperProfile,
    // Overview
    CaptureRegion,
    ShowFirstUseGuide,
    DismissFirstUseGuide,
    CaptureAndCopy,
    PinClipboard,
    RestoreLastClosed,
    ToggleGroupPins,
    RequestScreenPermission,
    // Pins tab
    PreviewPin(Option<String>),
    SelectGroup(String),
    NewGroupNameChanged(String),
    CreateGroup,
    ConfirmDeleteGroup(Option<String>),
    DeleteGroup(String),
    TogglePinClickThrough(String, bool),
    CopyPin(String),
    ClosePin(String),
    RestorePin(String),
    DeletePin(String),
    // History tab
    SelectHistoryPage(usize),
    HistoryDateChanged(HistoryDate),
    HistoryKindChanged(HistoryKind),
    SelectHistoryEntry(String),
    PinFromDoc(String),
    CopyDoc(String),
    SaveDoc(String),
    DeleteHistory(String),
    ShowRecentlyDeleted(bool),
    SelectRecentlyDeletedPage(usize),
    RestoreDeletedHistoryEntry(String),
    // Studio tab
    StudioPage(usize),
    SelectStudioDoc(String),
    RunOcr,
    OcrTextAction(text_editor::Action),
    SelectTtsVoice(String),
    SpeakOcrText,
    StopSpeaking,
    ExportTtsWav,
    ScanBarcodes,
    ScanBarcodeFile,
    CopyText(String),
    SelectAiKind(AiTaskKind),
    AiTargetLangChanged(String),
    RunAiTask,
    FormulaInputChanged(String),
    ConvertFormula,
    PinFormula,
    PinTranslationBackfill,
    ExportTable(String),
    ExportStructuredDoc(String),
    SelectPreviewFormat(ExportFormat),
    PreviewQualityChanged(u8),
    PreviewScaleChanged(u16),
    RunEncodingPreview,
    SaveEncodingPreview,
    SelectPdfPreset(PdfPagePreset),
    CalcPdfPages,
    ExportPdf,
    // Tools tab
    DelayedCapture(u8),
    ToggleFloatingDock,
    RecordWindow(u64, LogicalRect),
    StopRecording,
    PinLiveWindow(u64, String),
    RecordRegion(String),
    LoadRecoverableRecording(String),
    ConfirmRecordingDelete(Option<String>),
    DeleteRecording(String),
    RunScriptAction(String),
    SyncAccountChanged(String),
    ExportSyncEnvelope,
    SyncRemoteChanged(String),
    MergeSyncRemote,
    ApplySyncMerged,
    // Settings tab
    CaptureHistoryLimitChanged(String),
    PreviewHistoryCleanup,
    ConfirmHistoryCleanup,
    CancelHistoryCleanup,
    HistoryCleanupFinished(Result<(usize, std::path::PathBuf), String>),
    UndoHistoryRemoval,
    RecordShortcut(HotkeyAction),
    CheckUpdate,
    InstallUpdate,
    AutoCheckChanged(bool),
    ScCaptureChanged(String),
    ScCaptureCopyChanged(String),
    ScPinClipChanged(String),
    ScRestoreChanged(String),
    ScToggleChanged(String),
    DefaultFormatSelected(ExportFormat),
    JpegQualityChanged(u8),
    PinOpacityChanged(u8),
    RestoreStartupToggled(bool),
    ArrowNoteToggled(bool),
    PinSelMenuToggled(bool),
    GesturesEnabledToggled(bool),
    GesturesIgnoreChanged(String),
    AiModeSelected(String),
    AiUrlChanged(String),
    AiModelChanged(String),
    AiKeyChanged(String),
    SaveSettings,
    SetThemeMode(String),
    QuickToggleTheme,
    StartDrag,
    MinimizeWindow,
    ToggleMaximize,
    CloseWindow,
    QuitApp,
}

pub struct DashboardState {
    pub active_tab: DashboardTab,
    pub diagnostics: DiagnosticsSnapshot,
    pub show_first_use_guide: bool,
    pub first_use_capture_copied: bool,
    pub capture_shortcut_status: CaptureShortcutStatus,
    pub rejected_shortcuts: Vec<String>,
    pub active_capture_shortcut: String,
    pub settings: AppSettings,
    pub groups: Vec<PinGroup>,
    pub pins: Vec<PinItem>,
    pub history: Vec<HistoryEntry>,
    pub history_page: usize,
    history_date: HistoryDate,
    history_kind: HistoryKind,
    history_matches: Vec<usize>,
    history_selection: Option<usize>,
    pub pin_thumbs: HashMap<String, iced_image::Handle>,
    pub pin_preview: Option<iced_image::Handle>,
    pub history_thumbs: HashMap<String, iced_image::Handle>,
    pub showing_recently_deleted: bool,
    pub recently_deleted: Vec<HistoryEntry>,
    pub recently_deleted_page: usize,
    pub recently_deleted_error: Option<String>,
    pub new_group_name: String,
    pub deleting_group: Option<String>,
    pub group_notice: Option<(std::time::Instant, GroupNotice)>,
    pub toast: Option<String>,

    // Studio state
    pub studio_page: usize,
    pub selected_doc_id: String,
    pub ocr_text: text_editor::Content,
    pub ocr_rev: u64,
    pub ocr_running: bool,
    pub ocr_status: String,
    pub tts_voices: Vec<TtsVoiceInfo>,
    pub selected_voice: String,
    pub barcode_formats: Vec<BarcodeFormatInfo>,
    pub barcodes: Vec<DecodedBarcode>,
    pub barcode_scanning: bool,
    pub barcode_status: Option<String>,
    pub ai_kind: AiTaskKind,
    pub ai_target_lang: String,
    pub ai_status: String,
    pub ai_running: bool,
    pub ai_rev: u64,
    pub translation_doc: Option<TranslationDocument>,
    pub table_doc: Option<TableDocument>,
    pub structured_doc: Option<StructuredDocument>,
    pub formula_input: String,
    pub formula_conv: Option<FormulaConversions>,
    pub preview_rev: u64,
    pub preview_format: ExportFormat,
    pub preview_quality: u8,
    pub preview_scale: u16,
    pub preview_bytes: Option<usize>,
    pub preview_handle: Option<iced_image::Handle>,
    pub pdf_preset: PdfPagePreset,
    pub pdf_page_count: Option<usize>,

    // Tools & Sync state
    pub visible_windows: Vec<WindowCandidate>,
    pub region_history: Vec<RegionHistoryEntry>,
    pub recoverable_recs: Vec<RecordingSegmentManifest>,
    pub recording_active: bool,
    pub deleting_recording: Option<String>,
    pub sync_account: String,
    pub sync_local_json: String,
    pub sync_remote_json: String,
    pub sync_merge: Option<SyncMergeResult>,

    // Settings drafts
    pub capture_history_limit_input: String,
    pub history_cleanup_preview: Option<HistoryCleanupPlan>,
    pub history_cleanup_running: bool,
    pub gestures_ignore_text: String,
}

impl DashboardState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        diagnostics: DiagnosticsSnapshot,
        settings: AppSettings,
        groups: Vec<PinGroup>,
        pins: Vec<PinItem>,
        history: Vec<HistoryEntry>,
        tts_voices: Vec<TtsVoiceInfo>,
        barcode_formats: Vec<BarcodeFormatInfo>,
        visible_windows: Vec<WindowCandidate>,
        region_history: Vec<RegionHistoryEntry>,
        recoverable_recs: Vec<RecordingSegmentManifest>,
        recording_active: bool,
    ) -> Self {
        let selected_doc_id = history
            .first()
            .map(|h| h.document_id.clone())
            .unwrap_or_default();
        let gestures_ignore_text = settings.global_mouse_gestures.ignored_apps.join(", ");
        let capture_history_limit_input = settings.capture_history_limit.to_string();
        let active_capture_shortcut = settings.shortcuts.capture.clone();
        let history_matches = (0..history.len()).collect();
        let history_selection = (!history.is_empty()).then_some(0);
        Self {
            active_tab: DashboardTab::Overview,
            show_first_use_guide: false,
            first_use_capture_copied: false,
            capture_shortcut_status: CaptureShortcutStatus::default(),
            rejected_shortcuts: Vec::new(),
            active_capture_shortcut,
            diagnostics,
            settings,
            groups,
            pins,
            history,
            history_page: 0,
            history_date: HistoryDate::All,
            history_kind: HistoryKind::All,
            history_matches,
            history_selection,
            pin_thumbs: HashMap::new(),
            pin_preview: None,
            history_thumbs: HashMap::new(),
            showing_recently_deleted: false,
            recently_deleted: Vec::new(),
            recently_deleted_page: 0,
            recently_deleted_error: None,
            new_group_name: String::new(),
            deleting_group: None,
            group_notice: None,
            toast: None,
            studio_page: 0,
            selected_doc_id,
            ocr_text: text_editor::Content::new(),
            ocr_rev: 0,
            ocr_running: false,
            ocr_status: String::new(),
            tts_voices,
            selected_voice: String::new(),
            barcode_formats,
            barcodes: Vec::new(),
            barcode_scanning: false,
            barcode_status: None,
            ai_kind: AiTaskKind::Translate,
            ai_target_lang: "en".into(),
            ai_status: String::new(),
            ai_running: false,
            ai_rev: 0,
            translation_doc: None,
            table_doc: None,
            structured_doc: None,
            formula_input: String::new(),
            formula_conv: None,
            preview_rev: 0,
            preview_format: ExportFormat::Jpeg,
            preview_quality: 85,
            preview_scale: 100,
            preview_bytes: None,
            preview_handle: None,
            pdf_preset: PdfPagePreset::A4,
            pdf_page_count: None,
            visible_windows,
            region_history,
            recoverable_recs,
            recording_active,
            deleting_recording: None,
            sync_account: "user-local".into(),
            sync_local_json: String::new(),
            sync_remote_json: String::new(),
            sync_merge: None,
            capture_history_limit_input,
            history_cleanup_preview: None,
            history_cleanup_running: false,
            gestures_ignore_text,
        }
    }

    pub fn history_page_count(&self) -> usize {
        self.history_matches
            .len()
            .div_ceil(HISTORY_PAGE_SIZE)
            .max(1)
    }

    pub fn history_page_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.history_matches
            .chunks(HISTORY_PAGE_SIZE)
            .nth(self.history_page)
            .unwrap_or_default()
            .iter()
            .map(|&index| &self.history[index])
    }

    fn recently_deleted_page_count(&self) -> usize {
        self.recently_deleted
            .len()
            .div_ceil(HISTORY_PAGE_SIZE)
            .max(1)
    }

    pub fn select_recently_deleted_page(&mut self, page: usize) {
        self.recently_deleted_page = page.min(self.recently_deleted_page_count() - 1);
    }

    fn recently_deleted_page_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.recently_deleted
            .chunks(HISTORY_PAGE_SIZE)
            .nth(self.recently_deleted_page)
            .unwrap_or_default()
            .iter()
    }

    const STUDIO_SIZE: usize = 4;
    pub fn studio_pages(&self) -> usize {
        self.history.len().div_ceil(Self::STUDIO_SIZE).max(1)
    }
    pub fn studio_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.history
            .iter()
            .skip(self.studio_page * Self::STUDIO_SIZE)
            .take(Self::STUDIO_SIZE)
    }
    pub fn select_studio_doc(&mut self, id: String) {
        if self.selected_doc_id != id {
            self.barcodes.clear();
            self.barcode_status = None;
            self.ocr_rev += 1;
            self.ocr_text = text_editor::Content::new();
            self.ocr_status.clear();
            self.invalidate_ai_result();
            self.pdf_page_count = None;
            self.preview_handle = None;
            self.preview_bytes = None;
            self.selected_doc_id = id;
        }
    }
    pub fn invalidate_ai_result(&mut self) {
        self.ai_rev += 1;
        self.ai_status.clear();
        self.translation_doc = None;
        self.table_doc = None;
        self.structured_doc = None;
        self.formula_input.clear();
        self.formula_conv = None;
    }
    pub fn visible_history_entries(&self) -> impl Iterator<Item = &HistoryEntry> {
        let active = (!self.showing_recently_deleted)
            .then(|| self.history_page_entries())
            .into_iter()
            .flatten();
        let deleted = self
            .showing_recently_deleted
            .then(|| self.recently_deleted_page_entries())
            .into_iter()
            .flatten();
        let studio = self.active_tab == DashboardTab::Studio;
        active
            .chain(deleted)
            .filter(move |_| !studio)
            .chain(self.studio_entries().filter(move |_| studio))
    }

    pub fn selected_history_entry(&self) -> Option<&HistoryEntry> {
        let position = self.history_selection?;
        let index = *self.history_matches.get(position)?;
        self.history.get(index)
    }

    pub fn select_history_entry(&mut self, id: &str) {
        if let Some(position) = self.find_history_position(id) {
            self.history_selection = Some(position);
            self.history_page = position / HISTORY_PAGE_SIZE;
        }
    }

    pub fn select_history_page(&mut self, page: usize) {
        self.history_page = page.min(self.history_page_count() - 1);
        self.history_selection =
            (!self.history_matches.is_empty()).then_some(self.history_page * HISTORY_PAGE_SIZE);
    }

    pub fn move_history_selection(&mut self, down: bool) {
        let count = self.history_matches.len();
        if count == 0 {
            return;
        }
        let position = self.history_selection.map_or(0, |position| {
            if down {
                (position + 1).min(count - 1)
            } else {
                position.saturating_sub(1)
            }
        });
        self.history_selection = Some(position);
        self.history_page = position / HISTORY_PAGE_SIZE;
    }

    pub fn history_scroll_fraction(&self) -> f32 {
        let n = self.history_page_entries().count();
        if n < 2 {
            return 0.0;
        }
        self.history_selection.map_or(0.0, |position| {
            (position % HISTORY_PAGE_SIZE) as f32 / (n - 1) as f32
        })
    }

    pub fn set_history_date(&mut self, date: HistoryDate) {
        self.history_date = date;
        self.reconcile_history(None, 0);
    }

    pub fn set_history_kind(&mut self, kind: HistoryKind) {
        self.history_kind = kind;
        self.reconcile_history(None, 0);
    }

    pub fn replace_history(&mut self, history: Vec<HistoryEntry>) {
        let selected_id = self.selected_history_entry().map(|entry| entry.id.clone());
        self.history = history;
        self.reconcile_history(selected_id.as_deref(), self.history_page);
    }

    fn find_history_position(&self, id: &str) -> Option<usize> {
        self.history_matches
            .iter()
            .position(|&index| self.history[index].id == id)
    }

    fn reconcile_history(&mut self, selected_id: Option<&str>, fallback_page: usize) {
        self.history_matches = matching_history(
            &self.history,
            self.history_date,
            self.history_kind,
            Local::now().date_naive(),
        );
        if let Some(position) = selected_id.and_then(|id| self.find_history_position(id)) {
            self.history_selection = Some(position);
            self.history_page = position / HISTORY_PAGE_SIZE;
        } else {
            self.select_history_page(fallback_page);
        }
    }
}

pub fn view_dashboard<'a>(
    st: &'a DashboardState,
    recording: Option<HotkeyAction>,
    update: &'a UpdateStatus,
) -> Element<'a, DashboardMessage> {
    let lang = &st.settings.language;
    let light = is_light_mode(&st.settings.theme_mode);
    let pal = palette(light);

    let active_tab_title = match st.active_tab {
        DashboardTab::Overview => tr(lang, "概览", "Overview"),
        DashboardTab::Pins => tr(lang, "贴图与分组", "Pins & Groups"),
        DashboardTab::History => tr(lang, "截图历史", "Capture History"),
        DashboardTab::Studio => tr(lang, "OCR 与 AI 工作台", "OCR & AI Studio"),
        DashboardTab::Tools => tr(lang, "工具与云同步", "Tools & Sync"),
        DashboardTab::Settings => tr(lang, "设置", "Settings"),
        DashboardTab::About => tr(lang, "关于", "About"),
    };

    let header = row![
        container(text("Px").size(13).color(Color::WHITE))
            .padding([3, 7])
            .style(move |_| container::Style {
                background: Some(Background::Color(pal.accent)),
                border: Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        text("PxPaste").size(14).style(txt_primary),
        text("·").size(13).style(txt_muted),
        text(active_tab_title).size(12.5).style(txt_secondary),
        Space::new().width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .height(Length::Fill);
    let drag_region: Element<'_, DashboardMessage> = if cfg!(target_os = "macos") {
        header.into()
    } else {
        mouse_area(header)
            .on_press(DashboardMessage::StartDrag)
            .on_double_click(DashboardMessage::ToggleMaximize)
            .into()
    };

    let theme_label = if light {
        tr(lang, "夜间", "Dark")
    } else {
        tr(lang, "日间", "Light")
    };
    let lang_label = if is_en(lang) { "中文" } else { "EN" };

    #[cfg(windows)]
    let (minimize, maximize, close) = ("\u{e921}", "\u{e922}", "\u{e8bb}");
    #[cfg(not(windows))]
    let (minimize, maximize, close) = ("\u{2014}", "\u{25a1}", "\u{2715}");

    let controls = row![
        drag_region,
        titlebar_pill_btn(theme_label, DashboardMessage::QuickToggleTheme),
        titlebar_pill_btn(lang_label, DashboardMessage::QuickToggleLanguage),
    ];
    let controls = if cfg!(target_os = "macos") {
        controls
    } else {
        controls
            .push(Space::new().width(6))
            .push(win_ctrl_btn(
                minimize,
                false,
                DashboardMessage::MinimizeWindow,
            ))
            .push(win_ctrl_btn(
                maximize,
                false,
                DashboardMessage::ToggleMaximize,
            ))
            .push(win_ctrl_btn(close, true, DashboardMessage::CloseWindow))
    };
    let titlebar = container(
        controls
            .spacing(4)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .height(Length::Fixed(40.0)),
    )
    .padding([0, 10])
    .width(Length::Fill)
    .style(move |theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.titlebar_bg)),
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                ..Default::default()
            },
            ..Default::default()
        }
    });

    let sidebar = container(
        column![
            nav_btn(
                tr(lang, "概览", "Overview"),
                None,
                st.active_tab == DashboardTab::Overview,
                DashboardMessage::SelectTab(DashboardTab::Overview),
            ),
            nav_btn(
                tr(lang, "贴图与分组", "Pins & Groups"),
                Some(st.diagnostics.active_pin_count),
                st.active_tab == DashboardTab::Pins,
                DashboardMessage::SelectTab(DashboardTab::Pins),
            ),
            nav_btn(
                tr(lang, "截图历史", "Capture History"),
                Some(st.history.len()),
                st.active_tab == DashboardTab::History,
                DashboardMessage::SelectTab(DashboardTab::History),
            ),
            nav_btn(
                tr(lang, "OCR 与 AI 工作台", "OCR & AI Studio"),
                None,
                st.active_tab == DashboardTab::Studio,
                DashboardMessage::SelectTab(DashboardTab::Studio),
            ),
            nav_btn(
                tr(lang, "工具与云同步", "Tools & Sync"),
                None,
                st.active_tab == DashboardTab::Tools,
                DashboardMessage::SelectTab(DashboardTab::Tools),
            ),
            nav_btn(
                tr(lang, "设置", "Settings"),
                None,
                st.active_tab == DashboardTab::Settings,
                DashboardMessage::SelectTab(DashboardTab::Settings),
            ),
            nav_btn(
                tr(lang, "关于", "About"),
                None,
                st.active_tab == DashboardTab::About,
                DashboardMessage::SelectTab(DashboardTab::About),
            ),
            Space::new().height(Length::Fill),
            row![
                iced::widget::tooltip(
                    button(iced::widget::canvas(PowerIcon).width(18).height(18))
                        .padding(9)
                        .on_press(DashboardMessage::QuitApp)
                        .style(|theme: &Theme, status| {
                            let p = palette(matches!(theme, Theme::Light));
                            button::Style {
                                background: Some(Background::Color(
                                    if matches!(
                                        status,
                                        button::Status::Hovered | button::Status::Pressed
                                    ) {
                                        p.danger_hover
                                    } else {
                                        p.danger_bg
                                    },
                                )),
                                border: Border {
                                    radius: 8.0.into(),
                                    ..Default::default()
                                },
                                ..Default::default()
                            }
                        }),
                    container(
                        text(tr(lang, "退出应用", "Quit App"))
                            .size(12)
                            .style(txt_primary)
                    )
                    .padding(6)
                    .style(sub_row_style),
                    iced::widget::tooltip::Position::Top,
                )
                .gap(6),
                text(tr(
                    lang,
                    "关闭窗口后仍在后台运行。",
                    "Closing the window keeps PxPaste running."
                ))
                .width(Length::Fill)
                .size(11)
                .style(txt_muted),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ]
        .spacing(6),
    )
    .width(Length::Fixed(210.0))
    .height(Length::Fill)
    .padding(14)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.sidebar_bg)),
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                ..Default::default()
            },
            ..Default::default()
        }
    });

    let body: Element<'_, DashboardMessage> = match st.active_tab {
        DashboardTab::Overview => view_overview(st),
        DashboardTab::Pins => view_pins(st),
        DashboardTab::History if st.showing_recently_deleted => view_recently_deleted(st),
        DashboardTab::History => view_history(st),
        DashboardTab::Studio => view_studio(st),
        DashboardTab::Tools => view_tools(st),
        DashboardTab::Settings => view_settings(st, recording),
        DashboardTab::About => view_about(lang, light),
    };

    let mut content_col = column![].spacing(12).width(Length::Fill);
    if st.active_tab == DashboardTab::About
        || matches!(
            update,
            UpdateStatus::Available(_) | UpdateStatus::Downloading
        )
    {
        let (message, action) = match update {
            UpdateStatus::Idle => (
                tr(lang, "软件更新", "Software update").to_owned(),
                Some(DashboardMessage::CheckUpdate),
            ),
            UpdateStatus::Checking => (
                tr(lang, "正在检查更新…", "Checking for updates…").into(),
                None,
            ),
            UpdateStatus::Current => (
                tr(lang, "已是最新版本", "Up to date").into(),
                Some(DashboardMessage::CheckUpdate),
            ),
            UpdateStatus::Available(r) => (
                format!(
                    "{} {} · {}",
                    tr(lang, "发现新版本", "New version"),
                    r.version,
                    tr(lang, "安装后自动重启", "Restarts after installation")
                ),
                Some(DashboardMessage::InstallUpdate),
            ),
            UpdateStatus::Downloading => (
                tr(
                    lang,
                    "正在下载安装包并校验…",
                    "Downloading and verifying installer…",
                )
                .into(),
                None,
            ),
            UpdateStatus::Error(e) => (
                format!("{} · {e}", tr(lang, "更新失败", "Update failed")),
                Some(DashboardMessage::CheckUpdate),
            ),
        };
        let mut line = row![text(message)
            .size(13)
            .style(txt_primary)
            .width(Length::Fill)]
        .align_y(Alignment::Center)
        .spacing(8);
        if let Some(msg) = action {
            let label = if matches!(msg, DashboardMessage::InstallUpdate) {
                tr(lang, "下载并安装", "Download & Install")
            } else {
                tr(lang, "检查更新", "Check for Updates")
            };
            line = line.push(dash_btn(label, true, false, msg));
        }
        content_col = content_col.push(card(line));
    }
    if let Some(ref toast) = st.toast {
        content_col = content_col.push(
            container(text(toast.as_str()).size(12.5).color(Color::WHITE))
                .padding([7, 12])
                .width(Length::Fill)
                .style(|theme: &Theme| {
                    let p = palette(matches!(theme, Theme::Light));
                    container::Style {
                        background: Some(Background::Color(p.toast_bg)),
                        border: Border {
                            radius: 7.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }
                }),
        );
    }
    content_col = content_col.push(body);

    let main_area = container(
        scrollable(content_col)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::hidden(),
            ))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(20)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.window_bg)),
            ..Default::default()
        }
    });

    let mut main_area = iced::widget::stack![main_area];
    if let (DashboardTab::Pins, Some(handle)) = (st.active_tab, &st.pin_preview) {
        let preview = container(
            column![
                dash_btn(
                    tr(lang, "关闭预览", "Close preview"),
                    false,
                    false,
                    DashboardMessage::PreviewPin(None)
                ),
                iced_image::Image::new(handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fill),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|theme: &Theme| container::Style {
            background: Some(Background::Color(
                palette(matches!(theme, Theme::Light)).window_bg,
            )),
            ..Default::default()
        });
        main_area = main_area.push(iced::widget::opaque(
            mouse_area(preview).on_press(DashboardMessage::PreviewPin(None)),
        ));
    }

    container(
        column![
            titlebar,
            row![sidebar, main_area]
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.window_bg)),
            border: Border {
                color: p.border,
                width: 1.0,
                ..Default::default()
            },
            ..Default::default()
        }
    })
    .into()
}

fn capture_shortcut_status_text(lang: &str, status: CaptureShortcutStatus) -> &str {
    match status {
        CaptureShortcutStatus::Registered => tr(
            lang,
            "区域截图快捷键已在系统注册。",
            "The capture shortcut is registered with the system.",
        ),
        CaptureShortcutStatus::Disabled => tr(
            lang,
            "区域截图快捷键未设置；仍可用截图按钮。",
            "No capture shortcut is set. You can still use the capture button.",
        ),
        CaptureShortcutStatus::Invalid => tr(
            lang,
            "区域截图快捷键格式无效。请输入一个主键，可加修饰键。",
            "The capture shortcut is invalid. Enter one main key, with optional modifiers.",
        ),
        CaptureShortcutStatus::Rejected => tr(
            lang,
            "系统未接受区域截图快捷键。它可能已被占用或保留；请换一组再试。",
            "The system rejected the capture shortcut. It may be in use or reserved; try another combination.",
        ),
        CaptureShortcutStatus::Unavailable => tr(
            lang,
            "无法初始化全局快捷键，暂不能检查冲突。请用截图按钮。",
            "Global shortcuts could not start, so conflicts cannot be checked. Use the capture button.",
        ),
    }
}

fn view_first_use_guide(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let shortcut = st.active_capture_shortcut.trim();
    let permission_needed = matches!(
        st.diagnostics.permissions.screen_recording,
        PermissionState::Denied | PermissionState::NotDetermined
    );
    let paste_key = if st.diagnostics.permissions.platform == "macos" {
        "⌘+V"
    } else {
        "Ctrl+V"
    };
    let key_instruction = if st.capture_shortcut_status == CaptureShortcutStatus::Registered {
        if is_en(lang) {
            format!("1. Press {shortcut}, or choose Try a Screenshot below.")
        } else {
            format!("1. 按 {shortcut}，也可点下方的「试着截图」。")
        }
    } else {
        tr(
            lang,
            "1. 点下方的「试着截图」，也可在设置里修改快捷键后再试。",
            "1. Choose Try a Screenshot below, or change the shortcut in Settings.",
        )
        .to_string()
    };
    let paste_instruction = if is_en(lang) {
        format!("3. Switch to an app that accepts images and press {paste_key}.")
    } else {
        format!("3. 切换到支持图片的应用，按 {paste_key} 粘贴。")
    };

    let mut guide = column![
        text(tr(lang, "第一次截图", "Your First Screenshot"))
            .size(17)
            .style(txt_primary),
        text(key_instruction).size(13).style(txt_primary),
        text(tr(
            lang,
            "2. 拖动框选，按 Enter 复制；按 Esc 取消。",
            "2. Drag to select an area. Press Enter to copy or Esc to cancel.",
        ))
        .size(13)
        .style(txt_primary),
        text(paste_instruction).size(13).style(txt_primary),
        text(capture_shortcut_status_text(
            lang,
            st.capture_shortcut_status
        ))
        .size(12)
        .style(txt_muted),
    ]
    .spacing(8);

    let primary_action = if permission_needed {
        guide = guide.push(text(tr(
            lang,
            "macOS 如未弹出提示，请在「系统设置 → 隐私与安全性 → 屏幕与系统音频录制」允许 PxPaste，再回来重试；必要时重启 PxPaste。",
            "On macOS, if no prompt appears, allow PxPaste in System Settings → Privacy & Security → Screen & System Audio Recording. Then retry; restart PxPaste if needed.",
        )).size(12).style(txt_secondary));
        dash_btn(
            tr(lang, "申请截图权限", "Request Capture Permission"),
            true,
            false,
            DashboardMessage::RequestScreenPermission,
        )
    } else {
        dash_btn(
            tr(lang, "试着截图", "Try a Screenshot"),
            true,
            false,
            DashboardMessage::CaptureRegion,
        )
    };

    if st.first_use_capture_copied {
        guide = guide.push(
            text(tr(
                lang,
                "截图已复制到剪贴板。粘贴成功后，回来点「完成」。",
                "The screenshot is on the clipboard. After pasting it, choose Done here.",
            ))
            .size(13)
            .style(txt_primary),
        );
    }

    card(
        guide.push(
            row![
                primary_action,
                dash_btn(
                    tr(lang, "修改快捷键", "Change Shortcut"),
                    false,
                    false,
                    DashboardMessage::SelectTab(DashboardTab::Settings)
                ),
                dash_btn(
                    if st.first_use_capture_copied {
                        tr(lang, "完成", "Done")
                    } else {
                        tr(lang, "跳过", "Skip")
                    },
                    false,
                    false,
                    DashboardMessage::DismissFirstUseGuide
                ),
            ]
            .spacing(8),
        ),
    )
}

fn view_overview(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let d = &st.diagnostics;
    let sc = &st.settings.shortcuts;
    let active_group_name = st
        .groups
        .iter()
        .find(|g| g.id == st.settings.active_group_id)
        .map(|g| g.name.as_str())
        .unwrap_or("Default");

    let header = row![
        column![
            text(tr(lang, "概览与快捷操作", "Overview & Quick Actions"))
                .size(20)
                .style(txt_primary),
            text(tr(
                lang,
                "跨屏冻结截图、源像素标注与桌面贴图。",
                "Multi-monitor capture, source-pixel annotation, and desktop pinning.",
            ))
            .size(12.5)
            .style(txt_muted),
        ]
        .spacing(4),
        Space::new().width(Length::Fill),
        dash_btn(
            tr(lang, "新手引导", "First-Use Guide"),
            false,
            false,
            DashboardMessage::ShowFirstUseGuide
        ),
        dash_btn(
            tr(lang, "刷新", "Refresh"),
            false,
            false,
            DashboardMessage::Refresh
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let actions_card = card(
        column![
            text(format!(
                "{} · {}: {active_group_name}",
                tr(lang, "快捷操作", "Quick Actions"),
                tr(lang, "当前分组", "Active Group")
            ))
            .size(14)
            .style(txt_primary),
            row![
                dash_btn(
                    format!("{} ({})", tr(lang, "区域截图", "Capture"), sc.capture),
                    true,
                    false,
                    DashboardMessage::CaptureRegion,
                ),
                dash_btn(
                    format!(
                        "{} ({})",
                        tr(lang, "截图并复制", "Capture & Copy"),
                        sc.capture_and_copy
                    ),
                    false,
                    false,
                    DashboardMessage::CaptureAndCopy,
                ),
                dash_btn(
                    format!(
                        "{} ({})",
                        tr(lang, "剪贴板贴图", "Pin Clipboard"),
                        sc.pin_clipboard
                    ),
                    false,
                    false,
                    DashboardMessage::PinClipboard,
                ),
            ]
            .spacing(8),
            row![
                dash_btn(
                    format!(
                        "{} ({})",
                        tr(lang, "恢复上次关闭", "Restore Last Closed"),
                        sc.restore_last_closed
                    ),
                    false,
                    false,
                    DashboardMessage::RestoreLastClosed,
                ),
                dash_btn(
                    format!(
                        "{} ({})",
                        tr(lang, "显示 / 隐藏贴图", "Show / Hide Pins"),
                        sc.toggle_pins_visibility
                    ),
                    false,
                    false,
                    DashboardMessage::ToggleGroupPins,
                ),
            ]
            .spacing(8),
        ]
        .spacing(10),
    );

    let m = d.last_metrics.as_ref();
    let stats_row = row![
        stat_box(
            tr(lang, "活动贴图", "Active Pins"),
            d.active_pin_count.to_string(),
        ),
        stat_box(
            tr(lang, "已关闭（可恢复）", "Closed (Recoverable)"),
            d.closed_pin_count.to_string(),
        ),
        stat_box(
            tr(lang, "上次抓屏耗时", "Snapshot Latency"),
            m.map(|x| format!("{} ms", x.snapshot_ms))
                .unwrap_or_else(|| "—".into()),
        ),
        stat_box(
            tr(lang, "首帧可交互耗时", "First Frame Latency"),
            m.and_then(|x| x.first_frame_ms)
                .map(|v| format!("{v} ms"))
                .unwrap_or_else(|| "—".into()),
        ),
    ]
    .spacing(10);

    let mut mon_col = column![text(format!(
        "{} ({})",
        tr(lang, "已连接显示器", "Connected Displays"),
        d.monitors.len()
    ))
    .size(14)
    .style(txt_primary)]
    .spacing(6);
    for mon in &d.monitors {
        let primary_tag = if mon.is_primary {
            format!(" [{}]", tr(lang, "主屏", "Primary"))
        } else {
            String::new()
        };
        mon_col = mon_col.push(
            text(format!(
                "{}{} · {}×{} @ ({}, {}) · {}%",
                mon.name,
                primary_tag,
                mon.physical_width,
                mon.physical_height,
                mon.physical_x,
                mon.physical_y,
                (mon.scale_factor * 100.0).round() as i32
            ))
            .size(12.5)
            .style(txt_secondary),
        );
    }

    let need_perm = matches!(
        d.permissions.screen_recording,
        PermissionState::Denied | PermissionState::NotDetermined
    );
    let mut runtime_row = row![text(format!(
        "{}: {} / {}   ·   {}: {:?}   ·   {}: {:?}",
        tr(lang, "平台", "Platform"),
        d.platform,
        d.arch,
        tr(lang, "录屏权限", "Screen Recording"),
        d.permissions.screen_recording,
        tr(lang, "辅助功能", "Accessibility"),
        d.permissions.accessibility,
    ))
    .size(12.5)
    .style(txt_secondary),]
    .spacing(10)
    .align_y(Alignment::Center);
    if need_perm {
        runtime_row = runtime_row.push(dash_btn(
            tr(lang, "申请权限", "Request Permission"),
            true,
            false,
            DashboardMessage::RequestScreenPermission,
        ));
    }

    let runtime_card = card(
        column![
            text(tr(lang, "运行环境与存储", "Runtime & Storage"))
                .size(14)
                .style(txt_primary),
            runtime_row,
            text(format!(
                "{}: {} · {}: {}",
                tr(lang, "数据目录", "Data Dir"),
                d.data_dir,
                tr(lang, "启动清理孤立缓存", "Orphan blobs cleaned"),
                d.orphan_blobs_cleaned
            ))
            .size(11.5)
            .style(txt_muted),
        ]
        .spacing(8),
    );

    let mut body = column![header].spacing(14);
    if st.show_first_use_guide {
        body = body.push(view_first_use_guide(st));
    }
    body.push(actions_card)
        .push(stats_row)
        .push(card(mon_col))
        .push(runtime_card)
        .into()
}

fn pin_thumbnail<'a>(st: &DashboardState, pin: &PinItem) -> Element<'a, DashboardMessage> {
    let PinContent::Image { document_id, .. } = &pin.content else {
        return Space::new().into();
    };
    let Some(handle) = st.pin_thumbs.get(document_id) else {
        return text(tr(&st.settings.language, "无预览", "No preview"))
            .size(11)
            .style(txt_muted)
            .into();
    };
    thumbnail_preview(
        handle,
        button(iced_image::Image::new(handle.clone()).width(100).height(60))
            .padding(2)
            .style(button::text)
            .on_press(DashboardMessage::PreviewPin(Some(document_id.clone())))
            .into(),
    )
}

fn thumbnail_preview<'a>(
    handle: &iced_image::Handle,
    thumb: Element<'a, DashboardMessage>,
) -> Element<'a, DashboardMessage> {
    iced::widget::tooltip(
        thumb,
        container(
            iced_image::Image::new(handle.clone())
                .width(400)
                .height(240),
        )
        .padding(4)
        .style(sub_row_style),
        iced::widget::tooltip::Position::Right,
    )
    .gap(8)
    .into()
}

#[derive(Debug, Clone)]
pub enum GroupNotice {
    Created(String),
    Deleted,
    Empty,
    Failed,
}

#[derive(Clone, PartialEq)]
struct GroupChoice(String, String);
impl std::fmt::Display for GroupChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}

fn view_pins(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let active_gid = &st.settings.active_group_id;
    let open_pins: Vec<&PinItem> = st
        .pins
        .iter()
        .filter(|p| p.closed_at.is_none() && &p.group_id == active_gid)
        .collect();
    let closed_pins: Vec<&PinItem> = st
        .pins
        .iter()
        .filter(|p| p.closed_at.is_some() && &p.group_id == active_gid)
        .collect();

    let header = row![
        column![
            text(tr(lang, "贴图分组与恢复", "Pin Groups & Recovery"))
                .size(20)
                .style(txt_primary),
            text(tr(
                lang,
                "按分组管理桌面贴图、解锁鼠标穿透或恢复已关闭的贴图。",
                "Manage desktop pins by group, unlock click-through, or restore closed pins.",
            ))
            .size(12.5)
            .style(txt_muted),
        ]
        .spacing(4),
        Space::new().width(Length::Fill),
        dash_btn(
            tr(lang, "显示 / 隐藏分组", "Show / Hide Group"),
            false,
            false,
            DashboardMessage::ToggleGroupPins,
        ),
        dash_btn(
            tr(lang, "恢复上次关闭", "Restore Last Closed"),
            true,
            false,
            DashboardMessage::RestoreLastClosed,
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    let choices: Vec<_> = st
        .groups
        .iter()
        .map(|g| {
            let mut label = if g.id == pxpaste_core::pin::DEFAULT_GROUP_ID {
                tr(lang, "默认分组", "Default").into()
            } else {
                g.name.clone()
            };
            if g.hidden {
                label.push_str(tr(lang, "（隐藏）", " (Hidden)"));
            }
            GroupChoice(g.id.clone(), label)
        })
        .collect();
    let selected = choices.iter().find(|g| &g.0 == active_gid).cloned();
    let mut selector = row![
        iced::widget::pick_list(choices, selected, |g: GroupChoice| {
            DashboardMessage::SelectGroup(g.0)
        })
        .width(Length::Fill)
        .text_size(13)
    ]
    .align_y(Alignment::Center)
    .spacing(8);
    let confirming = st.deleting_group.as_ref() == Some(active_gid);
    if active_gid != pxpaste_core::pin::DEFAULT_GROUP_ID {
        selector = selector.push(dash_btn(
            tr(lang, "删除分组", "Delete Group"),
            false,
            true,
            DashboardMessage::ConfirmDeleteGroup(Some(active_gid.clone())),
        ));
    }
    let mut grp_row = column![selector].spacing(8);
    if confirming {
        grp_row = grp_row
            .push(
                text(tr(
                    lang,
                    "删除此分组？所有贴图（含已关闭的贴图）将移至默认分组。",
                    "Delete this group? All pins, including closed pins, will move to Default.",
                ))
                .size(12)
                .style(txt_secondary),
            )
            .push(
                row![
                    dash_btn(
                        tr(lang, "取消", "Cancel"),
                        false,
                        false,
                        DashboardMessage::ConfirmDeleteGroup(None)
                    ),
                    dash_btn(
                        tr(lang, "确认删除", "Confirm Delete"),
                        false,
                        true,
                        DashboardMessage::DeleteGroup(active_gid.clone())
                    )
                ]
                .spacing(8),
            );
    }
    grp_row = grp_row.push(
        row![
            text_input(
                tr(lang, "新分组名称…", "New group name…"),
                &st.new_group_name
            )
            .on_input(DashboardMessage::NewGroupNameChanged)
            .on_submit(DashboardMessage::CreateGroup)
            .width(Length::Fill)
            .padding([5, 8])
            .size(12.5),
            dash_btn(
                tr(lang, "+ 新建分组", "+ Add Group"),
                true,
                false,
                DashboardMessage::CreateGroup
            )
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    );
    if let Some((_, notice)) = &st.group_notice {
        let msg = match notice {
            GroupNotice::Created(name) => {
                format!("{} {name}", tr(lang, "已创建分组", "Created group"))
            }
            GroupNotice::Deleted => tr(
                lang,
                "分组已删除，贴图已移至默认分组",
                "Group deleted. Pins moved to Default.",
            )
            .into(),
            GroupNotice::Empty => tr(lang, "请输入分组名称", "Enter a group name").into(),
            GroupNotice::Failed => tr(
                lang,
                "分组操作失败，请重试",
                "Could not update groups. Please try again.",
            )
            .into(),
        };
        grp_row = grp_row.push(text(msg).size(12).style(txt_secondary));
    }

    let mut open_col = column![text(format!(
        "{} ({})",
        tr(lang, "当前分组活动贴图", "Active Pins in Group"),
        open_pins.len()
    ))
    .size(14)
    .style(txt_primary)]
    .spacing(8);

    if open_pins.is_empty() {
        open_col = open_col.push(
            text(tr(
                lang,
                "当前分组暂无活动贴图。",
                "No active pins in this group.",
            ))
            .size(12.5)
            .style(txt_muted),
        );
    } else {
        for p in open_pins {
            let ct_lbl = if p.click_through {
                tr(lang, "取消穿透", "Disable Click-Through")
            } else {
                tr(lang, "鼠标穿透", "Click-Through")
            };
            open_col = open_col.push(
                container(
                    row![
                        pin_thumbnail(st, p),
                        column![
                            text(pin_summary(lang, p)).size(13).style(txt_primary),
                            text(format!(
                                "pos=({}, {}) · zoom={}% · opacity={}%{}",
                                p.x.round() as i32,
                                p.y.round() as i32,
                                (p.zoom * 100.0).round() as i32,
                                (p.opacity * 100.0).round() as i32,
                                if p.click_through {
                                    " · CLICK-THROUGH"
                                } else {
                                    ""
                                }
                            ))
                            .size(11.5)
                            .style(txt_muted),
                        ]
                        .spacing(2),
                        Space::new().width(Length::Fill),
                        dash_btn(
                            ct_lbl,
                            p.click_through,
                            false,
                            DashboardMessage::TogglePinClickThrough(p.id.clone(), !p.click_through),
                        ),
                        dash_btn(
                            tr(lang, "复制", "Copy"),
                            false,
                            false,
                            DashboardMessage::CopyPin(p.id.clone()),
                        ),
                        dash_btn(
                            tr(lang, "关闭", "Close"),
                            false,
                            true,
                            DashboardMessage::ClosePin(p.id.clone()),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding(8)
                .style(sub_row_style),
            );
        }
    }

    let mut closed_col = column![text(format!(
        "{} ({})",
        tr(lang, "当前分组已关闭贴图", "Closed Pins in Group"),
        closed_pins.len()
    ))
    .size(14)
    .style(txt_primary)]
    .spacing(8);

    if closed_pins.is_empty() {
        closed_col = closed_col.push(
            text(tr(
                lang,
                "当前分组暂无可恢复的已关闭贴图。",
                "No closed pins waiting for recovery.",
            ))
            .size(12.5)
            .style(txt_muted),
        );
    } else {
        for p in closed_pins {
            closed_col = closed_col.push(
                container(
                    row![
                        pin_thumbnail(st, p),
                        text(pin_summary(lang, p)).size(13).style(txt_primary),
                        Space::new().width(Length::Fill),
                        dash_btn(
                            tr(lang, "恢复", "Restore"),
                            true,
                            false,
                            DashboardMessage::RestorePin(p.id.clone()),
                        ),
                        dash_btn(
                            tr(lang, "永久删除", "Delete"),
                            false,
                            true,
                            DashboardMessage::DeletePin(p.id.clone()),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .padding(8)
                .style(sub_row_style),
            );
        }
    }

    column![
        header,
        card(
            column![
                text(tr(lang, "贴图分组", "Pin Groups"))
                    .size(14)
                    .style(txt_primary),
                grp_row
            ]
            .spacing(8)
        ),
        card(open_col),
        card(closed_col),
    ]
    .spacing(14)
    .into()
}

fn view_history(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let header = row![
        column![
            text(tr(lang, "截图历史", "Capture History"))
                .size(20)
                .style(txt_primary),
            text(if cfg!(target_os = "macos") {
                tr(
                    lang,
                    "↑ / ↓ 选择，回车或 ⌘C 复制",
                    "↑ / ↓ to select, Return or ⌘C to copy",
                )
            } else {
                tr(
                    lang,
                    "↑ / ↓ 选择，Enter 或 Ctrl+C 复制",
                    "↑ / ↓ to select, Enter or Ctrl+C to copy",
                )
            })
            .size(12.5)
            .style(txt_muted),
        ]
        .spacing(4),
        Space::new().width(Length::Fill),
        dash_btn(
            tr(lang, "最近删除", "Recently Deleted"),
            false,
            false,
            DashboardMessage::ShowRecentlyDeleted(true),
        ),
        dash_btn(
            tr(lang, "撤销移除", "Undo Removal"),
            false,
            false,
            DashboardMessage::UndoHistoryRemoval,
        ),
        dash_btn(
            tr(lang, "刷新", "Refresh"),
            false,
            false,
            DashboardMessage::Refresh
        ),
    ]
    .align_y(Alignment::Center);

    let mut dates = row![text(tr(lang, "日期", "Date")).size(12)]
        .spacing(6)
        .align_y(Alignment::Center);
    for (value, zh, en) in [
        (HistoryDate::All, "不限", "Any"),
        (HistoryDate::Today, "今天", "Today"),
        (HistoryDate::Yesterday, "昨天", "Yesterday"),
        (HistoryDate::LastSevenDays, "近 7 天", "Last 7 days"),
        (HistoryDate::LastThirtyDays, "近 30 天", "Last 30 days"),
    ] {
        dates = dates.push(dash_btn(
            tr(lang, zh, en),
            st.history_date == value,
            false,
            DashboardMessage::HistoryDateChanged(value),
        ));
    }
    let mut kinds = row![text(tr(lang, "类型", "Type")).size(12)]
        .spacing(6)
        .align_y(Alignment::Center);
    for (value, zh, en) in [
        (HistoryKind::All, "不限", "Any"),
        (HistoryKind::Screenshot, "普通截图", "Screenshot"),
        (HistoryKind::Longshot, "长截图", "Scrolling capture"),
    ] {
        kinds = kinds.push(dash_btn(
            tr(lang, zh, en),
            st.history_kind == value,
            false,
            DashboardMessage::HistoryKindChanged(value),
        ));
    }
    let selected = st.selected_history_entry().map(|h| h.id.as_str());
    let filter_summary = format!(
        "{} · {} / {}",
        tr(lang, "符合条件", "Matches"),
        st.history_matches.len(),
        st.history.len()
    );

    let mut list = column![].spacing(10);
    if st.history_matches.is_empty() {
        list = list.push(card(
            text(if st.history.is_empty() {
                tr(lang, "暂无截图记录。", "No captures recorded yet.")
            } else {
                tr(
                    lang,
                    "没有符合条件的截图。",
                    "No captures match these filters.",
                )
            })
            .size(13)
            .style(txt_muted),
        ));
    } else {
        for h in st.history_page_entries() {
            let thumb: Element<'_, DashboardMessage> =
                if let Some(handle) = st.history_thumbs.get(&h.document_id) {
                    thumbnail_preview(
                        handle,
                        iced_image::Image::new(handle.clone())
                            .width(120)
                            .height(72)
                            .into(),
                    )
                } else {
                    container(text("IMG").size(11).color(Color::from_rgb8(100, 116, 139)))
                        .width(Length::Fixed(120.0))
                        .height(Length::Fixed(72.0))
                        .center_x(Length::Fixed(120.0))
                        .center_y(Length::Fixed(72.0))
                        .style(sub_row_style)
                        .into()
                };

            let is_selected = selected == Some(h.id.as_str());
            let action = match h.action.as_str() {
                "copy" => tr(lang, "复制", "Copied"),
                "pin" => tr(lang, "贴图", "Pinned"),
                "save" => tr(lang, "保存", "Saved"),
                "longshot_copy" => tr(lang, "长截图 · 复制", "Scrolling capture · Copied"),
                "longshot_pin" => tr(lang, "长截图 · 贴图", "Scrolling capture · Pinned"),
                "longshot_save" => tr(lang, "长截图 · 保存", "Scrolling capture · Saved"),
                "longshot_pdf" => tr(lang, "长截图 · PDF", "Scrolling capture · PDF"),
                _ => h.action.as_str(),
            };
            let captured_at = h
                .created_at
                .with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let selector = button(
                row![
                    thumb,
                    column![
                        text(format!("{}×{} px · {}", h.width, h.height, action))
                            .size(13.5)
                            .style(txt_primary),
                        text(captured_at).size(11.5).style(txt_muted),
                    ]
                    .spacing(4),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .width(Length::Fill)
            .on_press(DashboardMessage::SelectHistoryEntry(h.id.clone()))
            .style(|_, _| button::Style::default());
            list = list.push(
                container(
                    row![
                        selector,
                        dash_btn(
                            tr(lang, "贴图", "Pin"),
                            true,
                            false,
                            DashboardMessage::PinFromDoc(h.document_id.clone()),
                        ),
                        dash_btn(
                            tr(lang, "复制", "Copy"),
                            false,
                            false,
                            DashboardMessage::CopyDoc(h.document_id.clone()),
                        ),
                        dash_btn(
                            tr(lang, "保存", "Save"),
                            false,
                            false,
                            DashboardMessage::SaveDoc(h.document_id.clone()),
                        ),
                        dash_btn(
                            "✕",
                            false,
                            true,
                            DashboardMessage::DeleteHistory(h.id.clone()),
                        ),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(10)
                .style(move |theme: &Theme| {
                    let p = palette(matches!(theme, Theme::Light));
                    container::Style {
                        background: Some(Background::Color(if is_selected {
                            p.surface_alt
                        } else {
                            p.card_bg
                        })),
                        border: Border {
                            color: if is_selected { p.accent } else { p.border },
                            width: if is_selected { 2.0 } else { 1.0 },
                            radius: 10.0.into(),
                        },
                        ..Default::default()
                    }
                }),
            );
        }
    }

    let mut content = column![
        header,
        dates,
        kinds,
        text(filter_summary).size(12).style(txt_muted),
    ]
    .spacing(10);
    let page_count = st.history_page_count();
    if page_count > 1 {
        let page = st.history_page;
        let mut navigation = row![].align_y(Alignment::Center).spacing(8);
        if page > 0 {
            navigation = navigation.push(dash_btn(
                tr(lang, "首页", "First"),
                false,
                false,
                DashboardMessage::SelectHistoryPage(0),
            ));
            navigation = navigation.push(dash_btn(
                tr(lang, "上一页", "Previous"),
                false,
                false,
                DashboardMessage::SelectHistoryPage(page - 1),
            ));
        }
        navigation = navigation.push(
            text(format!("{} / {page_count}", page + 1))
                .size(12)
                .style(txt_secondary),
        );
        if page + 1 < page_count {
            navigation = navigation.push(dash_btn(
                tr(lang, "下一页", "Next"),
                false,
                false,
                DashboardMessage::SelectHistoryPage(page + 1),
            ));
            navigation = navigation.push(dash_btn(
                tr(lang, "末页", "Last"),
                false,
                false,
                DashboardMessage::SelectHistoryPage(page_count - 1),
            ));
        }
        content = content.push(navigation);
    }
    if st.history_matches.is_empty() {
        return content.push(list).into();
    }
    content
        .push(
            scrollable(list)
                .id(history_scroll_id())
                .width(Length::Fill)
                .height(Length::Fixed(410.0)),
        )
        .into()
}

fn view_recently_deleted(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let page = st.recently_deleted_page;
    let page_count = st.recently_deleted_page_count();
    let header = row![
        column![
            text(tr(lang, "最近删除", "Recently Deleted"))
                .size(20)
                .style(txt_primary),
            text(tr(
                lang,
                "按移除时间排序，可单独恢复截图。不自动永久删除。",
                "Most recently removed first. Restore individual captures; nothing is purged automatically.",
            ))
            .size(12.5)
            .style(txt_muted),
        ]
        .spacing(4),
        Space::new().width(Length::Fill),
        dash_btn(
            tr(lang, "返回截图历史", "Back to History"),
            false,
            false,
            DashboardMessage::ShowRecentlyDeleted(false),
        ),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    let content = column![header].spacing(10);
    if let Some(error) = st.recently_deleted_error.as_ref() {
        return content
            .push(card(
                row![
                    text(format!(
                        "{} · {error}",
                        tr(lang, "无法读取最近删除", "Could not load recently deleted")
                    ))
                    .width(Length::Fill)
                    .style(txt_muted),
                    dash_btn(
                        tr(lang, "重试", "Retry"),
                        false,
                        false,
                        DashboardMessage::Refresh,
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ))
            .into();
    }
    if st.recently_deleted.is_empty() {
        return content
            .push(card(
                text(tr(
                    lang,
                    "暂无移除的截图。手动移除或清理的截图会在这里显示。",
                    "No deleted captures. Captures removed individually or during cleanup appear here.",
                ))
                .size(13)
                .style(txt_muted),
            ))
            .into();
    }

    let mut navigation = row![text(format!(
        "{} · {}",
        tr(lang, "移除的截图", "Removed captures"),
        st.recently_deleted.len()
    ))
    .size(12)
    .style(txt_muted)]
    .spacing(8)
    .align_y(Alignment::Center);
    if page_count > 1 {
        if page > 0 {
            navigation = navigation.push(dash_btn(
                tr(lang, "上一页", "Previous"),
                false,
                false,
                DashboardMessage::SelectRecentlyDeletedPage(page - 1),
            ));
        }
        navigation = navigation.push(text(format!("{} / {page_count}", page + 1)).size(12));
        if page + 1 < page_count {
            navigation = navigation.push(dash_btn(
                tr(lang, "下一页", "Next"),
                false,
                false,
                DashboardMessage::SelectRecentlyDeletedPage(page + 1),
            ));
        }
    }
    let mut list = column![].spacing(10);
    for entry in st.recently_deleted_page_entries() {
        let thumb: Element<'_, DashboardMessage> =
            if let Some(handle) = st.history_thumbs.get(&entry.document_id) {
                thumbnail_preview(
                    handle,
                    iced_image::Image::new(handle.clone())
                        .width(120)
                        .height(72)
                        .into(),
                )
            } else {
                container(
                    text(tr(lang, "无预览", "No preview"))
                        .size(11)
                        .style(txt_muted),
                )
                .center_x(Length::Fixed(120.0))
                .center_y(Length::Fixed(72.0))
                .style(sub_row_style)
                .into()
            };
        let kind = if entry.action.starts_with("longshot_") {
            tr(lang, "长截图", "Scrolling capture")
        } else {
            tr(lang, "截图", "Capture")
        };
        let captured_at = entry
            .created_at
            .with_timezone(&Local)
            .format("%Y-%m-%d %H:%M:%S");
        list = list.push(card(
            row![
                thumb,
                column![
                    text(format!("{kind} · {}×{} px", entry.width, entry.height))
                        .size(13.5)
                        .style(txt_primary),
                    text(format!(
                        "{} · {captured_at}",
                        tr(lang, "拍摄时间", "Captured")
                    ))
                    .size(11.5)
                    .style(txt_muted),
                ]
                .spacing(4),
                Space::new().width(Length::Fill),
                dash_btn(
                    tr(lang, "恢复", "Restore"),
                    true,
                    false,
                    DashboardMessage::RestoreDeletedHistoryEntry(entry.id.clone()),
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ));
    }
    content
        .push(navigation)
        .push(
            scrollable(list)
                .id(history_scroll_id())
                .width(Length::Fill)
                .height(Length::Fixed(410.0)),
        )
        .into()
}

fn view_studio(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;
    let header = column![
        text(tr(
            lang,
            "OCR、条码识别与 AI 工作台",
            "OCR, Barcode & AI Studio"
        ))
        .size(20)
        .style(txt_primary),
        text(tr(
            lang,
            "先选一张截图，再提取文字、翻译或转换格式。",
            "Choose a screenshot, then extract, translate, or convert its content.",
        ))
        .size(12.5)
        .style(txt_muted),
    ]
    .spacing(4);

    let mut doc_row = column![].spacing(8);
    if st.history.is_empty() {
        doc_row = doc_row.push(
            text(tr(
                lang,
                "暂无截图，请先截取需要识别的内容。",
                "Take a screenshot to start recognition.",
            ))
            .size(13)
            .style(txt_muted),
        );
    } else {
        let mut nav = row![text(tr(lang, "选择截图", "Choose screenshot"))
            .size(14)
            .style(txt_primary)]
        .spacing(10)
        .align_y(Alignment::Center);
        if let Some(h) = st
            .history
            .iter()
            .find(|h| h.document_id == st.selected_doc_id)
        {
            nav = nav.push(
                text(format!(
                    "{} {} · {}×{}",
                    tr(lang, "已选", "Selected"),
                    h.created_at.with_timezone(&Local).format("%m-%d %H:%M:%S"),
                    h.width,
                    h.height
                ))
                .size(12)
                .style(txt_secondary)
                .width(Length::Fill),
            );
        }
        let page = st.studio_page;
        nav = nav
            .push(
                button(text("‹"))
                    .on_press_maybe(page.checked_sub(1).map(DashboardMessage::StudioPage)),
            )
            .push(text(format!("{} / {}", page + 1, st.studio_pages())).size(12))
            .push(button(text("›")).on_press_maybe(
                (page + 1 < st.studio_pages()).then_some(DashboardMessage::StudioPage(page + 1)),
            ));
        let mut tiles = row![].spacing(8);
        for h in st.studio_entries() {
            let selected = h.document_id == st.selected_doc_id;
            let thumb: Element<'_, DashboardMessage> =
                if let Some(handle) = st.history_thumbs.get(&h.document_id) {
                    thumbnail_preview(
                        handle,
                        iced_image::Image::new(handle.clone())
                            .width(Length::Fill)
                            .height(76)
                            .into(),
                    )
                } else {
                    container(text(tr(lang, "预览不可用", "No preview")).size(11))
                        .height(76)
                        .width(Length::Fill)
                        .into()
                };
            let tile = button(
                column![
                    thumb,
                    text(
                        h.created_at
                            .with_timezone(&Local)
                            .format("%m-%d %H:%M:%S")
                            .to_string()
                    )
                    .size(12),
                    text(format!("{}×{}", h.width, h.height)).size(11)
                ]
                .spacing(3)
                .align_x(Alignment::Center),
            )
            .padding(6)
            .width(Length::FillPortion(1))
            .style(if selected {
                button::primary
            } else {
                button::secondary
            })
            .on_press(DashboardMessage::SelectStudioDoc(h.document_id.clone()));
            tiles = tiles.push(tile);
        }
        doc_row = doc_row.push(nav).push(tiles);
    }

    let has_source = !st.selected_doc_id.is_empty();
    let ocr_text = st.ocr_text.text();
    let has_text = !ocr_text.trim().is_empty();
    let ocr_action = row![
        button(text(if st.ocr_running {
            tr(lang, "正在识别…", "Recognizing…")
        } else {
            tr(lang, "提取文字", "Extract Text")
        }))
        .on_press_maybe((has_source && !st.ocr_running).then_some(DashboardMessage::RunOcr)),
        button(text(tr(lang, "复制全文", "Copy All")))
            .on_press_maybe(has_text.then_some(DashboardMessage::CopyText(ocr_text))),
        text(st.ocr_status.as_str()).size(12).style(txt_secondary),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut voice_row = row![
        button(text(tr(lang, "朗读", "Speak")))
            .on_press_maybe(has_text.then_some(DashboardMessage::SpeakOcrText)),
        dash_btn(
            tr(lang, "停止朗读", "Stop Speaking"),
            false,
            false,
            DashboardMessage::StopSpeaking
        ),
        button(text(tr(lang, "导出 WAV", "Save WAV")))
            .on_press_maybe(has_text.then_some(DashboardMessage::ExportTtsWav)),
    ]
    .spacing(6);
    for v in st.tts_voices.iter().take(3) {
        voice_row = voice_row.push(dash_btn(
            v.name.clone(),
            v.id == st.selected_voice,
            false,
            DashboardMessage::SelectTtsVoice(v.id.clone()),
        ));
    }
    let ocr_card = card(
        column![
            text(tr(lang, "离线 OCR", "Offline OCR"))
                .size(14)
                .style(txt_primary),
            ocr_action,
            text_editor(&st.ocr_text)
                .placeholder(tr(
                    lang,
                    "识别结果可在这里编辑、选择和复制。",
                    "Edit, select, or copy recognized text here."
                ))
                .on_action(DashboardMessage::OcrTextAction)
                .height(Length::Fixed(142.0))
                .padding(8)
                .size(13),
            voice_row,
        ]
        .spacing(8),
    );

    // Barcode Scanner Card
    let mut barcode_header = row![
        text(format!(
            "{} ({} {})",
            tr(
                lang,
                "二维码与工业条码扫描",
                "QR & Industrial Barcode Scanner"
            ),
            st.barcode_formats.len(),
            tr(lang, "种码制", "formats")
        ))
        .size(14)
        .style(txt_primary),
        Space::new().width(Length::Fill),
    ]
    .align_y(Alignment::Center)
    .spacing(6);
    if st.barcode_scanning {
        barcode_header = barcode_header.push(
            text(tr(lang, "正在扫描…", "Scanning…"))
                .size(12)
                .style(txt_muted),
        );
    } else {
        if !st.selected_doc_id.is_empty() {
            barcode_header = barcode_header.push(dash_btn(
                tr(lang, "扫描所选截图", "Scan Selected Capture"),
                true,
                false,
                DashboardMessage::ScanBarcodes,
            ));
        }
        barcode_header = barcode_header.push(dash_btn(
            tr(lang, "扫描图片…", "Scan Image…"),
            st.selected_doc_id.is_empty(),
            false,
            DashboardMessage::ScanBarcodeFile,
        ));
    }

    let mut bc_col = column![barcode_header].spacing(6);
    if let Some(status) = &st.barcode_status {
        bc_col = bc_col.push(text(status).size(12).style(txt_muted));
    } else if st.barcodes.is_empty() && !st.barcode_scanning {
        bc_col = bc_col.push(
            text(tr(lang, "尚未扫描到条码。", "No barcodes scanned yet."))
                .size(12)
                .style(txt_muted),
        );
    }
    for b in &st.barcodes {
        bc_col = bc_col.push(
            row![
                text(format!("[{}] {}", b.format, b.text))
                    .size(12.5)
                    .style(txt_primary),
                Space::new().width(Length::Fill),
                dash_btn(
                    tr(lang, "复制", "Copy"),
                    false,
                    false,
                    DashboardMessage::CopyText(b.text.clone()),
                ),
            ]
            .align_y(Alignment::Center),
        );
    }

    // Keep the local and online paths explicit before the user starts recognition.
    let provider = &st.settings.ai_provider;
    let online = provider.mode == "openai_compatible";
    let provider_ready = pxpaste_app::ai_service::check_provider(st.ai_kind, provider).is_ok();
    let translate = st.ai_kind == AiTaskKind::Translate;
    let mut ai_actions = row![
        button(text(if st.ai_running {
            tr(lang, "正在处理…", "Working…")
        } else if online {
            tr(lang, "发送截图并识别", "Send Screenshot & Recognize")
        } else {
            tr(lang, "从本地 OCR 提取", "Extract from Local OCR")
        }))
        .on_press_maybe(
            (has_source
                && provider_ready
                && !st.ai_running
                && (!translate || !st.ai_target_lang.trim().is_empty()))
            .then_some(DashboardMessage::RunAiTask)
        ),
        text(st.ai_status.as_str()).size(12).style(txt_accent),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if translate {
        ai_actions = ai_actions.push(
            text_input(
                tr(lang, "目标语言，如 en", "Target language, e.g. en"),
                &st.ai_target_lang,
            )
            .on_input(DashboardMessage::AiTargetLangChanged)
            .width(Length::Fixed(155.0))
            .padding([4, 8])
            .size(12),
        );
    }
    let provider_note = if online && provider_ready {
        tr(lang, "在线模式：只有点击识别才会把当前截图发送给已配置的服务。", "Online mode: clicking Recognize sends the selected screenshot to your configured provider.")
    } else if online {
        tr(
            lang,
            "请在设置中填写并保存服务地址、模型及 API Key。",
            "Set and save the endpoint, model, and API key in Settings.",
        )
    } else if !provider_ready {
        tr(lang, "图片翻译和公式识别需要在线服务。手动输入 LaTeX 仍可离线转换。", "Image translation and formula recognition need an online provider. You can still convert typed LaTeX offline.")
    } else {
        tr(
            lang,
            "离线模式：仅用 OCR 文本粗略整理，不会发送截图。",
            "Offline mode: simple formatting from OCR text; the screenshot stays on this device.",
        )
    };
    let mut ai_col = column![
        text(tr(lang, "AI 工作台", "AI Workbench"))
            .size(14)
            .style(txt_primary),
        row![
            dash_btn(
                tr(lang, "翻译", "Translate"),
                translate,
                false,
                DashboardMessage::SelectAiKind(AiTaskKind::Translate)
            ),
            dash_btn(
                tr(lang, "表格", "Table"),
                st.ai_kind == AiTaskKind::Table,
                false,
                DashboardMessage::SelectAiKind(AiTaskKind::Table)
            ),
            dash_btn(
                tr(lang, "文档", "Document"),
                st.ai_kind == AiTaskKind::Document,
                false,
                DashboardMessage::SelectAiKind(AiTaskKind::Document)
            ),
            dash_btn(
                tr(lang, "公式", "Formula"),
                st.ai_kind == AiTaskKind::Formula,
                false,
                DashboardMessage::SelectAiKind(AiTaskKind::Formula)
            ),
        ]
        .spacing(6),
        text(provider_note).size(12).style(txt_muted),
        ai_actions,
    ]
    .spacing(8);

    match st.ai_kind {
        AiTaskKind::Formula => {
            ai_col = ai_col.push(
                row![
                    text_input("LaTeX", &st.formula_input)
                        .on_input(DashboardMessage::FormulaInputChanged)
                        .padding([5, 8])
                        .size(12.5)
                        .width(Length::Fill),
                    dash_btn(
                        tr(lang, "转换", "Convert"),
                        true,
                        false,
                        DashboardMessage::ConvertFormula,
                    ),
                    dash_btn(
                        tr(lang, "公式贴图", "Pin Formula"),
                        false,
                        false,
                        DashboardMessage::PinFormula,
                    ),
                ]
                .spacing(6),
            );
            if let Some(ref conv) = st.formula_conv {
                ai_col = ai_col.push(
                    text(format!(
                        "Typst: {}\nAsciiMath: {}\nOMML: {}",
                        conv.typst,
                        conv.asciimath,
                        conv.word_omml.chars().take(120).collect::<String>()
                    ))
                    .size(11.5)
                    .style(txt_secondary),
                );
            }
        }
        AiTaskKind::Table => {
            if let Some(ref tbl) = st.table_doc {
                ai_col = ai_col.push(
                    row![
                        text(format!(
                            "{}×{} ({} cells)",
                            tbl.rows,
                            tbl.cols,
                            tbl.cells.len()
                        ))
                        .size(12.5)
                        .style(txt_secondary),
                        Space::new().width(Length::Fill),
                        dash_btn(
                            "CSV",
                            false,
                            false,
                            DashboardMessage::ExportTable("csv".into()),
                        ),
                        dash_btn(
                            "XLSX",
                            true,
                            false,
                            DashboardMessage::ExportTable("xlsx".into()),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            }
        }
        AiTaskKind::Document => {
            if let Some(ref doc) = st.structured_doc {
                ai_col = ai_col.push(
                    row![
                        text(format!("{} ({} nodes)", doc.title, doc.nodes.len()))
                            .size(12.5)
                            .style(txt_secondary),
                        Space::new().width(Length::Fill),
                        dash_btn(
                            "Markdown",
                            false,
                            false,
                            DashboardMessage::ExportStructuredDoc("markdown".into()),
                        ),
                        dash_btn(
                            "LaTeX",
                            false,
                            false,
                            DashboardMessage::ExportStructuredDoc("latex".into()),
                        ),
                        dash_btn(
                            "DOCX",
                            true,
                            false,
                            DashboardMessage::ExportStructuredDoc("docx".into()),
                        ),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                );
            }
        }
        AiTaskKind::Translate => {
            if let Some(ref tr_doc) = st.translation_doc {
                ai_col = ai_col.push(dash_btn(
                    tr(lang, "原地译文回填贴图", "Pin In-Place Translated Image"),
                    true,
                    false,
                    DashboardMessage::PinTranslationBackfill,
                ));
                for b in tr_doc.blocks.iter().take(5) {
                    ai_col = ai_col.push(
                        text(format!("{}  ←  {}", b.translated_text, b.source_text))
                            .size(12)
                            .style(txt_secondary),
                    );
                }
            }
        }
    }

    // Encoding Preview & Paginated PDF row
    let mut enc_col = column![
        text(tr(lang, "保存前编码压缩实时预览", "Live Encoding Preview"))
            .size(14)
            .style(txt_primary),
        row![
            dash_btn(
                "PNG",
                st.preview_format == ExportFormat::Png,
                false,
                DashboardMessage::SelectPreviewFormat(ExportFormat::Png),
            ),
            dash_btn(
                "JPEG",
                st.preview_format == ExportFormat::Jpeg,
                false,
                DashboardMessage::SelectPreviewFormat(ExportFormat::Jpeg),
            ),
            dash_btn(
                "WebP",
                st.preview_format == ExportFormat::Webp,
                false,
                DashboardMessage::SelectPreviewFormat(ExportFormat::Webp),
            ),
            dash_btn(
                tr(lang, "预览", "Preview"),
                true,
                false,
                DashboardMessage::RunEncodingPreview,
            ),
            dash_btn(
                tr(lang, "精确保存", "Save Exact"),
                false,
                false,
                DashboardMessage::SaveEncodingPreview,
            ),
        ]
        .spacing(5),
        row![
            text(format!("Q:{}", st.preview_quality))
                .size(11.5)
                .style(txt_muted),
            slider(
                30..=100,
                st.preview_quality,
                DashboardMessage::PreviewQualityChanged
            )
            .width(Length::Fixed(100.0)),
            text(format!("{}%", st.preview_scale))
                .size(11.5)
                .style(txt_muted),
            slider(
                25..=150,
                st.preview_scale,
                DashboardMessage::PreviewScaleChanged
            )
            .width(Length::Fixed(100.0)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
        text(
            st.preview_bytes
                .map(|b| format!("{:.1} KB (rev #{})", b as f64 / 1024.0, st.preview_rev))
                .unwrap_or_else(|| tr(
                    lang,
                    "点击预览查看精确体积",
                    "Click Preview for exact size"
                )
                .into()),
        )
        .size(12)
        .style(txt_muted),
    ]
    .spacing(6);
    if let Some(ref handle) = st.preview_handle {
        enc_col = enc_col.push(
            iced_image::Image::new(handle.clone())
                .width(Length::Fill)
                .height(Length::Fixed(120.0)),
        );
    }

    let pdf_col = column![
        text(tr(lang, "长图分页导出 PDF", "Paginated PDF Export"))
            .size(14)
            .style(txt_primary),
        row![
            dash_btn(
                "A4",
                st.pdf_preset == PdfPagePreset::A4,
                false,
                DashboardMessage::SelectPdfPreset(PdfPagePreset::A4),
            ),
            dash_btn(
                "Letter",
                st.pdf_preset == PdfPagePreset::Letter,
                false,
                DashboardMessage::SelectPdfPreset(PdfPagePreset::Letter),
            ),
            dash_btn(
                tr(lang, "单页自适应", "Fit Image"),
                st.pdf_preset == PdfPagePreset::FitImage,
                false,
                DashboardMessage::SelectPdfPreset(PdfPagePreset::FitImage),
            ),
        ]
        .spacing(6),
        row![
            dash_btn(
                tr(lang, "计算页数", "Calc Pages"),
                false,
                false,
                DashboardMessage::CalcPdfPages,
            ),
            dash_btn(
                tr(lang, "导出 PDF", "Export PDF"),
                true,
                false,
                DashboardMessage::ExportPdf,
            ),
        ]
        .spacing(6),
        text(
            st.pdf_page_count
                .map(|c| format!("{} {c}", tr(lang, "预计分页数：", "Estimated pages:")))
                .unwrap_or_else(|| tr(
                    lang,
                    "无丢行、无重复行自动切页。",
                    "Zero dropped or duplicate pixel rows."
                )
                .into()),
        )
        .size(12)
        .style(txt_muted),
    ]
    .spacing(8);

    column![
        header,
        card(doc_row),
        ocr_card,
        card(ai_col),
        card(bc_col),
        row![card(enc_col), card(pdf_col),].spacing(12),
    ]
    .spacing(14)
    .into()
}

fn view_tools(st: &DashboardState) -> Element<'_, DashboardMessage> {
    let lang = &st.settings.language;

    let mut header = row![
        column![
            text(tr(
                lang,
                "扩展工具、实时窗口、录屏恢复与云同步",
                "Tools, Live Windows, Recording Recovery & Sync"
            ))
            .size(20)
            .style(txt_primary),
            text(tr(
                lang,
                "延时截图、悬浮工具栏、实时窗口贴图、历史选区、录屏中断恢复与白名单云同步。",
                "Delayed capture, Floating Dock, Live Window Pins, Region History, Recording Recovery, and Cloud Sync.",
            ))
            .size(12.5)
            .style(txt_muted),
        ]
        .spacing(4),
        Space::new().width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if st.recording_active {
        header = header.push(dash_btn(
            tr(lang, "⏹ 停止录屏", "⏹ Stop Recording"),
            false,
            true,
            DashboardMessage::StopRecording,
        ));
    }
    header = header.push(dash_btn(
        tr(lang, "刷新", "Refresh"),
        false,
        false,
        DashboardMessage::Refresh,
    ));

    let quick_card = card(
        column![
            text(tr(
                lang,
                "延时截图与悬浮工具栏",
                "Delayed Capture & Floating Dock"
            ))
            .size(14)
            .style(txt_primary),
            row![
                dash_btn(
                    tr(lang, "延时截图 (3秒)", "Delayed Capture (3s)"),
                    true,
                    false,
                    DashboardMessage::DelayedCapture(3),
                ),
                dash_btn(
                    tr(lang, "延时截图 (5秒)", "Delayed Capture (5s)"),
                    false,
                    false,
                    DashboardMessage::DelayedCapture(5),
                ),
                dash_btn(
                    if st.settings.show_floating_dock {
                        tr(lang, "隐藏悬浮工具栏", "Hide Floating Dock")
                    } else {
                        tr(lang, "显示悬浮工具栏", "Show Floating Dock")
                    },
                    false,
                    false,
                    DashboardMessage::ToggleFloatingDock,
                ),
            ]
            .spacing(8),
        ]
        .spacing(8),
    );

    // Live windows
    let mut win_col = column![text(format!(
        "{} ({})",
        tr(lang, "窗口录制与实时贴图", "Window recording and live pins"),
        st.visible_windows.len()
    ))
    .size(14)
    .style(txt_primary)]
    .spacing(6);
    for w in &st.visible_windows {
        win_col = win_col.push(
            row![
                text(format!("{} ({})", w.title, w.process_name))
                    .width(Length::Fill)
                    .size(12.5)
                    .style(txt_secondary),
                dash_btn(
                    tr(lang, "录制窗口", "Record"),
                    false,
                    false,
                    DashboardMessage::RecordWindow(w.id, w.logical_bounds)
                ),
                Space::new().width(6),
                dash_btn(
                    tr(lang, "实时贴图", "Pin Live"),
                    true,
                    false,
                    DashboardMessage::PinLiveWindow(w.id, w.title.clone()),
                ),
            ]
            .align_y(Alignment::Center),
        );
    }

    // Region history + Recoverable recordings
    let mut reg_col = column![text(tr(lang, "历史选区记录", "Selection Region History"))
        .size(14)
        .style(txt_primary)]
    .spacing(6);
    for r in st.region_history.iter().take(6) {
        reg_col = reg_col.push(
            row![
                text(r.label.as_str()).size(12).style(txt_secondary),
                Space::new().width(Length::Fill),
                dash_btn(
                    tr(lang, "录屏", "Record"),
                    false,
                    false,
                    DashboardMessage::RecordRegion(r.id.clone()),
                ),
            ]
            .align_y(Alignment::Center),
        );
    }

    let mut rec_col = column![text(tr(lang, "可恢复录屏列表", "Recoverable Recordings"))
        .size(14)
        .style(txt_primary)]
    .spacing(6);
    if st.recoverable_recs.is_empty() {
        rec_col = rec_col.push(
            text(tr(lang, "暂无录屏分段。", "No saved recordings found."))
                .size(12)
                .style(txt_muted),
        );
    } else {
        for m in &st.recoverable_recs {
            let label = m
                .recorded_at
                .map(|time| {
                    chrono::DateTime::<Local>::from(time)
                        .format("rec-%Y%m%d-%H%M%S")
                        .to_string()
                })
                .unwrap_or_else(|| m.session_id.chars().take(19).collect());
            let confirm = st.deleting_recording.as_ref() == Some(&m.session_id);
            let actions = if confirm {
                row![
                    dash_btn(
                        tr(lang, "取消", "Cancel"),
                        false,
                        false,
                        DashboardMessage::ConfirmRecordingDelete(None)
                    ),
                    dash_btn(
                        tr(lang, "永久删除", "Delete now"),
                        false,
                        true,
                        DashboardMessage::DeleteRecording(m.session_id.clone())
                    ),
                ]
            } else {
                row![
                    dash_btn(
                        tr(lang, "打开剪辑", "Open Trim"),
                        true,
                        false,
                        DashboardMessage::LoadRecoverableRecording(m.session_id.clone())
                    ),
                    dash_btn(
                        tr(lang, "删除", "Delete"),
                        false,
                        true,
                        DashboardMessage::ConfirmRecordingDelete(Some(m.session_id.clone()))
                    ),
                ]
            }
            .spacing(5);
            let meta = if confirm {
                tr(lang, "同时删除帧和音频", "Remove frames and audio").to_owned()
            } else {
                format!(
                    "{} × {} · {} {}",
                    m.width,
                    m.height,
                    m.frame_files.len(),
                    tr(lang, "帧", "frames")
                )
            };
            rec_col = rec_col.push(
                row![
                    column![
                        text(label).size(12).style(txt_primary),
                        text(meta).size(11).style(txt_muted)
                    ]
                    .width(Length::Fill)
                    .spacing(2),
                    actions,
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
    }

    // Script actions card (if any configured)
    let mut script_col = column![text(tr(lang, "自定义脚本动作", "Script Actions"))
        .size(14)
        .style(txt_primary)]
    .spacing(6);
    if st.settings.script_actions.is_empty() {
        script_col = script_col.push(
            text(tr(
                lang,
                "可在配置文件中声明 script_actions，自动替换 {file} 与 {text}。",
                "Configure script_actions in settings JSON to run commands with {file} and {text}.",
            ))
            .size(12)
            .style(txt_muted),
        );
    } else {
        for act in &st.settings.script_actions {
            script_col = script_col.push(
                row![
                    text(format!("{} ({})", act.name, act.command))
                        .size(12.5)
                        .style(txt_primary),
                    Space::new().width(Length::Fill),
                    dash_btn(
                        tr(lang, "运行", "Run"),
                        true,
                        false,
                        DashboardMessage::RunScriptAction(act.id.clone()),
                    ),
                ]
                .align_y(Alignment::Center),
            );
        }
    }

    // Cloud Sync Whitelist Card
    let mut sync_col = column![
        text(tr(
            lang,
            "云配置白名单同步与冲突合并",
            "Cloud Config Sync Whitelist & Merge"
        ))
        .size(14)
        .style(txt_primary),
        row![
            text_input("account_id", &st.sync_account)
                .on_input(DashboardMessage::SyncAccountChanged)
                .width(Length::Fixed(160.0))
                .padding([5, 8])
                .size(12),
            dash_btn(
                tr(lang, "导出白名单配置", "Export Envelope"),
                true,
                false,
                DashboardMessage::ExportSyncEnvelope,
            ),
            dash_btn(
                tr(lang, "合并远端 JSON", "Merge Remote JSON"),
                false,
                false,
                DashboardMessage::MergeSyncRemote,
            ),
        ]
        .spacing(6),
        text_input(
            tr(
                lang,
                "粘贴远端同步 JSON 进行三方合并...",
                "Paste remote sync JSON..."
            ),
            &st.sync_remote_json,
        )
        .on_input(DashboardMessage::SyncRemoteChanged)
        .padding([6, 8])
        .size(12),
    ]
    .spacing(8);

    if !st.sync_local_json.is_empty() {
        sync_col = sync_col.push(
            text(format!(
                "{}: {} bytes",
                tr(
                    lang,
                    "已导出白名单配置（自动剔除本地路径与密钥）",
                    "Exported whitelisted payload"
                ),
                st.sync_local_json.len()
            ))
            .size(11.5)
            .style(txt_accent),
        );
    }
    if let Some(ref res) = st.sync_merge {
        sync_col = sync_col.push(
            row![
                text(format!(
                    "{}: {} · {}: {}",
                    tr(lang, "应用字段", "Applied"),
                    res.applied_remote_fields.len(),
                    tr(lang, "冲突", "Conflicts"),
                    res.conflicts.len()
                ))
                .size(12)
                .style(txt_secondary),
                Space::new().width(Length::Fill),
                dash_btn(
                    tr(lang, "应用合并结果", "Apply Merged"),
                    true,
                    false,
                    DashboardMessage::ApplySyncMerged,
                ),
            ]
            .align_y(Alignment::Center),
        );
    }

    column![
        header,
        quick_card,
        card(win_col),
        row![card(reg_col), card(rec_col)].spacing(12),
        card(script_col),
        card(sync_col),
    ]
    .spacing(14)
    .into()
}

fn view_about(lang: &str, light: bool) -> Element<'_, DashboardMessage> {
    // Official light and dark marks from https://brand.github.com/foundations/logo.
    static MARK_ON_LIGHT: OnceLock<iced_image::Handle> = OnceLock::new();
    static MARK_ON_DARK: OnceLock<iced_image::Handle> = OnceLock::new();
    let (mark, png): (_, &[u8]) = if light {
        (
            &MARK_ON_LIGHT,
            include_bytes!("../../../assets/icons/github-mark.png"),
        )
    } else {
        (
            &MARK_ON_DARK,
            include_bytes!("../../../assets/icons/github-mark-white.png"),
        )
    };
    let icon = iced_image::Image::new(
        mark.get_or_init(|| iced_image::Handle::from_bytes(png))
            .clone(),
    )
    .width(16)
    .height(16);
    let developer_link = button(
        row![
            icon,
            rich_text::<(), _, _, _>([span(DEVELOPER_NAME).underline(true)]).size(14)
        ]
        .align_y(Alignment::Center)
        .spacing(6),
    )
    .padding([3, 0])
    .on_press(DashboardMessage::OpenDeveloperProfile)
    .style(|theme: &Theme, status| {
        let p = palette(matches!(theme, Theme::Light));
        button::Style {
            text_color: if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                p.accent_text.scale_alpha(0.8)
            } else {
                p.accent_text
            },
            ..Default::default()
        }
    });

    let label = |value: &'static str| text(value).width(84).size(14).style(txt_secondary);
    card(
        column![
            row![
                label(tr(lang, "版本", "Version")),
                text(env!("CARGO_PKG_VERSION")).size(14).style(txt_primary)
            ]
            .align_y(Alignment::Center),
            row![label(tr(lang, "开发者", "Developer")), developer_link].align_y(Alignment::Center),
            row![
                label(tr(lang, "许可证", "License")),
                text(env!("CARGO_PKG_LICENSE")).size(14).style(txt_primary)
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(8),
    )
}

fn view_settings<'a>(
    st: &'a DashboardState,
    recording: Option<HotkeyAction>,
) -> Element<'a, DashboardMessage> {
    let lang = &st.settings.language;
    let sc = &st.settings.shortcuts;

    let header = column![
        text(tr(
            lang,
            "偏好设置与全局快捷键",
            "Settings & Global Shortcuts"
        ))
        .size(20)
        .style(txt_primary),
        text(tr(
            lang,
            "点击「保存设置」将更改保存在本机。",
            "Use Save Settings to keep changes on this device.",
        ))
        .size(12.5)
        .style(txt_muted),
    ]
    .spacing(4);

    let is_light = is_light_mode(&st.settings.theme_mode);
    let parsed_limit = st.capture_history_limit_input.trim().parse::<NonZeroU32>();
    let mut history_controls = column![
        text(tr(lang, "截图历史", "Capture History"))
            .size(14)
            .style(txt_primary),
        labeled_input(
            tr(lang, "清理时保留最近条数", "Keep Newest Entries When Cleaning Up"),
            &st.capture_history_limit_input,
            DashboardMessage::CaptureHistoryLimitChanged,
        ),
        text(tr(
            lang,
            "启动、截图和保存设置都不会删除历史。只有确认清理后，才会先备份再移除旧记录。",
            "Starting, capturing, and saving settings keep your history. Old entries are backed up and removed only after you confirm cleanup.",
        ))
        .size(12)
        .style(txt_muted),
    ]
    .spacing(8);
    if st.history_cleanup_running {
        history_controls = history_controls.push(text(tr(
            lang,
            "正在备份并清理…",
            "Backing up and cleaning up…",
        )));
    } else if let Some(plan) = &st.history_cleanup_preview {
        let detail = if is_en(lang) {
            format!(
                "Keep the newest {} entries; remove {} from history. All pins stay, including {} linked to these entries. The latest removal can be undone.",
                plan.keep, plan.removed_count(), plan.pinned_images
            )
        } else {
            format!(
                "保留最近 {} 条，移除 {} 条历史记录。所有置顶均保留，其中 {} 张与这些记录关联。可撤销最近一次移除。",
                plan.keep, plan.removed_count(), plan.pinned_images
            )
        };
        history_controls = history_controls
            .push(text(detail).size(12).style(txt_secondary))
            .push(
                row![
                    dash_btn(
                        tr(lang, "备份并清理", "Back Up and Clean Up"),
                        false,
                        true,
                        DashboardMessage::ConfirmHistoryCleanup
                    ),
                    dash_btn(
                        tr(lang, "取消", "Cancel"),
                        false,
                        false,
                        DashboardMessage::CancelHistoryCleanup
                    ),
                ]
                .spacing(8),
            );
    } else {
        let mut actions = row![].spacing(8);
        if parsed_limit.is_ok() {
            actions = actions.push(dash_btn(
                tr(lang, "预览清理", "Preview Cleanup"),
                false,
                false,
                DashboardMessage::PreviewHistoryCleanup,
            ));
        } else {
            history_controls = history_controls.push(
                text(tr(
                    lang,
                    "请输入大于 0 的整数。",
                    "Enter a whole number greater than 0.",
                ))
                .size(12)
                .style(txt_muted),
            );
        }
        actions = actions.push(dash_btn(
            tr(lang, "撤销最近移除", "Undo Last Removal"),
            false,
            false,
            DashboardMessage::UndoHistoryRemoval,
        ));
        history_controls = history_controls.push(actions);
    }
    let history_card = card(history_controls);
    let lang_card = card(
        column![
            text(tr(lang, "界面语言与外观主题", "Language & Appearance"))
                .size(14)
                .style(txt_primary),
            row![
                text(tr(lang, "语言：", "Language:"))
                    .size(12.5)
                    .style(txt_secondary),
                dash_btn(
                    "简体中文 (zh-CN)",
                    !is_en(lang),
                    false,
                    DashboardMessage::SetLanguage("zh-CN".into()),
                ),
                dash_btn(
                    "English (en-US)",
                    is_en(lang),
                    false,
                    DashboardMessage::SetLanguage("en-US".into()),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            row![
                text(tr(lang, "主题：", "Theme:"))
                    .size(12.5)
                    .style(txt_secondary),
                dash_btn(
                    tr(lang, "日间模式 (Light)", "Light Mode"),
                    is_light,
                    false,
                    DashboardMessage::SetThemeMode("light".into()),
                ),
                dash_btn(
                    tr(lang, "夜间模式 (Dark)", "Dark Mode"),
                    !is_light,
                    false,
                    DashboardMessage::SetThemeMode("dark".into()),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(10),
    );

    let shortcut = |label: &'static str,
                    value: &'a str,
                    change: fn(String) -> DashboardMessage,
                    action: HotkeyAction|
     -> Element<'a, DashboardMessage> {
        let active = recording == Some(action);
        let field: Element<'a, DashboardMessage> = if active {
            row![
                text(label).width(180).size(12.5).style(txt_secondary),
                text(tr(
                    lang,
                    "请按组合键 · Esc 取消",
                    "Press shortcut · Esc cancels"
                ))
                .size(12.5)
                .style(txt_primary)
                .width(Length::Fill)
            ]
            .spacing(10)
            .into()
        } else {
            labeled_input(label, value, change)
        };
        row![
            field,
            dash_btn(
                if active {
                    tr(lang, "取消", "Cancel")
                } else {
                    tr(lang, "录制", "Record")
                },
                active,
                false,
                DashboardMessage::RecordShortcut(action)
            )
        ]
        .align_y(Alignment::Center)
        .spacing(8)
        .into()
    };
    let hotkeys_card = card(
        column![
            text(tr(lang, "全局快捷键", "Global Hotkeys"))
                .size(14)
                .style(txt_primary),
            shortcut(
                tr(lang, "区域截图", "Capture Region"),
                &sc.capture,
                DashboardMessage::ScCaptureChanged,
                HotkeyAction::Capture,
            ),
            shortcut(
                tr(lang, "截图并复制", "Capture & Copy"),
                &sc.capture_and_copy,
                DashboardMessage::ScCaptureCopyChanged,
                HotkeyAction::CaptureAndCopy,
            ),
            shortcut(
                tr(lang, "剪贴板贴图", "Pin Clipboard"),
                &sc.pin_clipboard,
                DashboardMessage::ScPinClipChanged,
                HotkeyAction::PinClipboard,
            ),
            shortcut(
                tr(lang, "恢复上次关闭贴图", "Restore Last Closed"),
                &sc.restore_last_closed,
                DashboardMessage::ScRestoreChanged,
                HotkeyAction::RestoreLastClosed,
            ),
            shortcut(
                tr(lang, "显示 / 隐藏分组贴图", "Toggle Group Pins"),
                &sc.toggle_pins_visibility,
                DashboardMessage::ScToggleChanged,
                HotkeyAction::TogglePinsVisibility,
            ),
            if let Err(error)=crate::hotkeys::validate_shortcut_edit(sc){
                text(error.message(lang)).size(13).color(Color::from_rgb8(225,75,75))
            }else if st.rejected_shortcuts.is_empty() {
                text(capture_shortcut_status_text(lang, st.capture_shortcut_status))
                    .size(12)
                    .style(txt_muted)
            } else {
                let keys = st.rejected_shortcuts.join(", ");
                text(format!("{} {keys}\n{}",
                    tr(lang, "未生效的快捷键：", "Inactive shortcuts:"),
                    tr(lang, "这些组合可能已被其他软件占用或由系统保留。请在上方修改后点击「保存设置」。",
                       "Another app may be using these combinations, or the system may reserve them. Change them above and select Save Settings.")
                )).size(13).style(txt_primary)
            },
            dash_btn(
                tr(lang, "保存设置", "Save Settings"),
                true,
                false,
                DashboardMessage::SaveSettings,
            ),
        ]
        .spacing(8),
    );

    let export_card = card(
        column![
            text(tr(lang, "导出与贴图偏好", "Export & Pin Preferences"))
                .size(14)
                .style(txt_primary),
            row![
                text(tr(lang, "默认格式：", "Default Format:"))
                    .size(12.5)
                    .style(txt_secondary),
                dash_btn(
                    "PNG",
                    st.settings.default_export_format == ExportFormat::Png,
                    false,
                    DashboardMessage::DefaultFormatSelected(ExportFormat::Png),
                ),
                dash_btn(
                    "JPEG",
                    st.settings.default_export_format == ExportFormat::Jpeg,
                    false,
                    DashboardMessage::DefaultFormatSelected(ExportFormat::Jpeg),
                ),
                dash_btn(
                    "TIFF",
                    st.settings.default_export_format == ExportFormat::Tiff,
                    false,
                    DashboardMessage::DefaultFormatSelected(ExportFormat::Tiff),
                ),
                dash_btn(
                    "WebP",
                    st.settings.default_export_format == ExportFormat::Webp,
                    false,
                    DashboardMessage::DefaultFormatSelected(ExportFormat::Webp),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            row![
                text(format!(
                    "{} ({})",
                    tr(lang, "JPEG 质量", "JPEG Quality"),
                    st.settings.jpeg_quality
                ))
                .size(12.5)
                .width(Length::Fixed(180.0))
                .style(txt_secondary),
                slider(
                    40..=100,
                    st.settings.jpeg_quality,
                    DashboardMessage::JpegQualityChanged
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            row![
                text(format!(
                    "{} ({}%)",
                    tr(lang, "默认贴图透明度", "Default Pin Opacity"),
                    (st.settings.default_pin_opacity * 100.0).round() as u8
                ))
                .size(12.5)
                .width(Length::Fixed(180.0))
                .style(txt_secondary),
                slider(
                    30..=100,
                    (st.settings.default_pin_opacity * 100.0).round() as u8,
                    DashboardMessage::PinOpacityChanged,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            checkbox(st.settings.auto_update_check)
                .label(tr(
                    lang,
                    "启动时及每天自动检查更新",
                    "Check for updates at startup and daily"
                ))
                .on_toggle(DashboardMessage::AutoCheckChanged)
                .text_size(12.5),
            checkbox(st.settings.restore_pins_on_startup)
                .label(tr(
                    lang,
                    "启动时自动恢复上次未关闭贴图",
                    "Restore Open Pins on Startup",
                ))
                .on_toggle(DashboardMessage::RestoreStartupToggled)
                .text_size(12.5),
            checkbox(st.settings.arrow_double_click_note)
                .label(tr(lang, "箭头双击添加文字说明", "Arrow Double-Click Note"))
                .on_toggle(DashboardMessage::ArrowNoteToggled)
                .text_size(12.5),
            checkbox(st.settings.pin_text_selection_menu)
                .label(tr(
                    lang,
                    "贴图划词快捷菜单",
                    "Pin Text Selection Quick Menu"
                ))
                .on_toggle(DashboardMessage::PinSelMenuToggled)
                .text_size(12.5),
            checkbox(st.settings.global_mouse_gestures.enabled)
                .label(tr(lang, "启用全局鼠标手势", "Enable Global Mouse Gestures"))
                .on_toggle(DashboardMessage::GesturesEnabledToggled)
                .text_size(12.5),
            labeled_input(
                tr(lang, "手势忽略应用", "Gesture Ignored Apps"),
                &st.gestures_ignore_text,
                DashboardMessage::GesturesIgnoreChanged,
            ),
        ]
        .spacing(8),
    );

    let ai_card = card(
        column![
            text(tr(
                lang,
                "在线 AI 服务配置（可选）",
                "Online AI Provider (Optional)"
            ))
            .size(14)
            .style(txt_primary),
            row![
                dash_btn(
                    tr(lang, "本地离线模式", "Offline Local"),
                    st.settings.ai_provider.mode != "openai_compatible",
                    false,
                    DashboardMessage::AiModeSelected("offline_local".into()),
                ),
                dash_btn(
                    tr(lang, "OpenAI 兼容视觉接口", "OpenAI-Compatible Vision API"),
                    st.settings.ai_provider.mode == "openai_compatible",
                    false,
                    DashboardMessage::AiModeSelected("openai_compatible".into()),
                ),
            ]
            .spacing(8),
            labeled_input(
                "Endpoint URL",
                &st.settings.ai_provider.endpoint_url,
                DashboardMessage::AiUrlChanged,
            ),
            labeled_input(
                tr(lang, "模型名称", "Model"),
                &st.settings.ai_provider.model,
                DashboardMessage::AiModelChanged,
            ),
            text_input(
                tr(lang, "API Key（仅本地保存）", "API Key (local only)"),
                &st.settings.ai_provider.api_key,
            )
            .secure(true)
            .on_input(DashboardMessage::AiKeyChanged)
            .padding([8, 10])
            .size(13),
            row![
                Space::new().width(Length::Fill),
                dash_btn(
                    tr(lang, "保存设置", "Save Settings"),
                    true,
                    false,
                    DashboardMessage::SaveSettings,
                ),
            ],
        ]
        .spacing(8),
    );

    column![
        header,
        lang_card,
        history_card,
        hotkeys_card,
        export_card,
        ai_card
    ]
    .spacing(14)
    .into()
}

fn pin_summary(lang: &str, p: &PinItem) -> String {
    match &p.content {
        PinContent::Image {
            source_width,
            source_height,
            ..
        } => format!(
            "{} · {source_width}×{source_height}px",
            tr(lang, "图片贴图", "Image Pin")
        ),
        PinContent::Text { text, .. } => format!(
            "{} · {}",
            tr(lang, "文本贴图", "Text Pin"),
            text.chars().take(40).collect::<String>().replace('\n', " ")
        ),
        PinContent::Color { hex, rgb, .. } => {
            format!("{} · {hex} ({rgb})", tr(lang, "颜色贴图", "Color Pin"))
        }
        PinContent::Files { paths } => {
            format!("{} · {}", tr(lang, "文件贴图", "Files Pin"), paths.len())
        }
        PinContent::Formula { latex, .. } => format!(
            "{} · {}",
            tr(lang, "公式贴图", "Formula Pin"),
            latex.chars().take(40).collect::<String>()
        ),
        PinContent::LiveWindow { title, .. } => format!(
            "{} · {}",
            tr(lang, "实时窗口", "Live Window"),
            title.chars().take(40).collect::<String>()
        ),
        _ => tr(lang, "贴图", "Pin").to_string(),
    }
}

fn txt_primary(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(palette(matches!(theme, Theme::Light)).text_primary),
    }
}

fn txt_secondary(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(palette(matches!(theme, Theme::Light)).text_secondary),
    }
}

fn txt_muted(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(palette(matches!(theme, Theme::Light)).text_muted),
    }
}

fn txt_accent(theme: &Theme) -> text::Style {
    text::Style {
        color: Some(palette(matches!(theme, Theme::Light)).accent_text),
    }
}

fn titlebar_pill_btn<'a>(
    label: impl Into<String>,
    msg: DashboardMessage,
) -> Element<'a, DashboardMessage> {
    button(text(label.into()).size(11.5))
        .padding([4, 9])
        .on_press(msg)
        .style(|theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: Some(Background::Color(if hovered {
                    p.btn_hover
                } else {
                    p.btn_bg
                })),
                text_color: p.btn_text,
                border: Border {
                    color: p.border_subtle,
                    width: 1.0,
                    radius: 5.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

struct PowerIcon;

impl iced::widget::canvas::Program<DashboardMessage> for PowerIcon {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<iced::widget::canvas::Geometry> {
        use iced::widget::canvas::{path, Frame, Path, Stroke};
        use iced::{Point, Radians};

        let mut frame = Frame::new(renderer, bounds.size());
        let symbol = Path::new(|builder| {
            builder.arc(path::Arc {
                center: Point::new(9.0, 10.0),
                radius: 6.5,
                start_angle: Radians(-0.95),
                end_angle: Radians(4.09),
            });
            builder.move_to(Point::new(9.0, 1.0));
            builder.line_to(Point::new(9.0, 10.0));
        });
        frame.stroke(
            &symbol,
            Stroke::default().with_color(Color::WHITE).with_width(1.8),
        );
        vec![frame.into_geometry()]
    }
}

fn win_ctrl_btn<'a>(
    symbol: &'a str,
    is_close: bool,
    msg: DashboardMessage,
) -> Element<'a, DashboardMessage> {
    #[cfg(windows)]
    let icon = text(symbol)
        .font(iced::Font::with_name("Segoe MDL2 Assets"))
        .size(10)
        .line_height(iced::widget::text::LineHeight::Relative(1.0));
    #[cfg(not(windows))]
    let icon = text(symbol).size(12.5);

    button(container(icon).center_x(36).center_y(30))
        .padding(0)
        .on_press(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if hovered {
                if is_close {
                    p.window_close_hover
                } else {
                    p.window_ctrl_hover
                }
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if hovered && is_close {
                    Color::WHITE
                } else {
                    p.text_primary
                },
                border: Border {
                    radius: 5.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn labeled_input<'a>(
    label: &'a str,
    val: &'a str,
    on_change: impl Fn(String) -> DashboardMessage + 'a,
) -> Element<'a, DashboardMessage> {
    row![
        text(label)
            .size(12.5)
            .width(Length::Fixed(180.0))
            .style(txt_secondary),
        text_input("", val)
            .on_input(on_change)
            .padding([5, 8])
            .size(12.5)
            .width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}

fn stat_box<'a>(label: &'a str, val: String) -> Element<'a, DashboardMessage> {
    container(
        column![
            text(label).size(11.5).style(txt_muted),
            text(val).size(20).style(txt_primary),
        ]
        .spacing(4),
    )
    .width(Length::Fill)
    .padding(12)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.card_bg)),
            border: Border {
                color: p.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    })
    .into()
}

fn card<'a>(inner: impl Into<Element<'a, DashboardMessage>>) -> Element<'a, DashboardMessage> {
    container(inner)
        .width(Length::Fill)
        .padding(14)
        .style(|theme: &Theme| {
            let p = palette(matches!(theme, Theme::Light));
            container::Style {
                background: Some(Background::Color(p.card_bg)),
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn sub_row_style(theme: &Theme) -> container::Style {
    let p = palette(matches!(theme, Theme::Light));
    container::Style {
        background: Some(Background::Color(p.surface_alt)),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

fn nav_btn<'a>(
    label: &'a str,
    badge: Option<usize>,
    active: bool,
    msg: DashboardMessage,
) -> Element<'a, DashboardMessage> {
    let mut r = row![text(label).size(13)].align_y(Alignment::Center);
    if let Some(count) = badge {
        r = r.push(Space::new().width(Length::Fill)).push(
            text(count.to_string())
                .size(11.5)
                .style(move |theme: &Theme| {
                    let p = palette(matches!(theme, Theme::Light));
                    text::Style {
                        color: Some(if active { Color::WHITE } else { p.accent_text }),
                    }
                }),
        );
    }
    button(r)
        .width(Length::Fill)
        .padding([8, 10])
        .on_press(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if active {
                p.accent
            } else if hovered {
                p.window_ctrl_hover
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if active { Color::WHITE } else { p.text_primary },
                border: Border {
                    radius: 7.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}

fn dash_btn<'a>(
    label: impl Into<String>,
    primary: bool,
    danger: bool,
    msg: DashboardMessage,
) -> Element<'a, DashboardMessage> {
    button(text(label.into()).size(12))
        .padding([6, 11])
        .on_press(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if primary {
                if hovered {
                    Color::from_rgb8(59, 130, 246)
                } else {
                    p.accent
                }
            } else if danger {
                if hovered {
                    p.danger_hover
                } else {
                    p.danger_bg
                }
            } else if hovered {
                p.btn_hover
            } else {
                p.btn_bg
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if primary || danger {
                    Color::WHITE
                } else {
                    p.btn_text
                },
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn calendar_presets_use_inclusive_local_day_boundaries() {
        let today = NaiveDate::from_ymd_opt(2026, 1, 20).unwrap();
        assert!(HistoryDate::Today.includes(today, today));
        assert!(!HistoryDate::Yesterday.includes(today, today));
        assert!(HistoryDate::Yesterday.includes(today.pred_opt().unwrap(), today));
        assert!(HistoryDate::LastSevenDays.includes(today - TimeDelta::days(6), today));
        assert!(!HistoryDate::LastSevenDays.includes(today - TimeDelta::days(7), today));
        assert!(HistoryDate::LastThirtyDays.includes(today - TimeDelta::days(29), today));
        assert!(!HistoryDate::LastThirtyDays.includes(today - TimeDelta::days(30), today));
        assert!(!HistoryDate::LastSevenDays.includes(today.succ_opt().unwrap(), today));
    }

    #[test]
    fn combined_filters_find_matches_beyond_the_first_unfiltered_page() {
        let created_at = Utc.with_ymd_and_hms(2026, 1, 10, 12, 0, 0).unwrap();
        let today = created_at.with_timezone(&Local).date_naive();
        let history = (0..HISTORY_PAGE_SIZE + 3)
            .map(|i| HistoryEntry {
                id: i.to_string(),
                document_id: i.to_string(),
                width: 100,
                height: 100,
                scale_factor: 1.0,
                action: if i == HISTORY_PAGE_SIZE + 1 {
                    "longshot_pdf".to_owned()
                } else {
                    "copy".to_owned()
                },
                created_at,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            matching_history(&history, HistoryDate::Today, HistoryKind::Longshot, today),
            vec![HISTORY_PAGE_SIZE + 1]
        );
        assert!(matching_history(
            &history,
            HistoryDate::Yesterday,
            HistoryKind::Longshot,
            today
        )
        .is_empty());
    }
}
