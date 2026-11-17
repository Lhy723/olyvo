//! Universal add-cloud page: catalog browsing, schema-driven draft editing and
//! an explicit confirmation step. Secret input lives only in masked GPUI input
//! state; the session never receives a secret value.

use crate::backend_config_model::{
    COMMON_TEMPLATES, CONFIG_PATH_NOTICE, CONFIG_SAFETY_NOTICE, ConfigCommand,
    EXPOSURE_STORAGE_NOTICE, EXPOSURE_WARNING, FieldSection, OptionId, WRITE_ACTION_NOTICE,
    common_template_prefill, form_fields, retained_secret_values, valid_remote_name,
};
use crate::session::{Command, SessionState};
use crate::store::SessionStore;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeMap;

/// View-local editor state. It owns only input entities and the selected field;
/// the authoritative draft lives in [`SessionState`].
pub(crate) struct AddCloudView {
    store: Entity<SessionStore>,
    search_input: Entity<InputState>,
    remote_input: Entity<InputState>,
    value_input: Entity<InputState>,
    search_value: String,
    remote_value: String,
    field_value: String,
    selected_field: Option<OptionId>,
    /// Masked secret values retained only for the explicit full-command reveal.
    /// Never dispatched into the session or copied into confirmation state.
    secret_values: BTreeMap<OptionId, String>,
    exposed_command: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl AddCloudView {
    pub(crate) fn new(
        store: Entity<SessionStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("按名称、描述、prefix、别名搜索…"));
        let remote_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("remote 名：a-z0-9_"));
        let value_input = cx.new(|cx| InputState::new(window, cx).placeholder("填写所选字段的值"));
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.search_value {
                        this.search_value = value.clone();
                        this.dispatch_config(ConfigCommand::SetQuery(value), cx);
                    }
                }
            },
        );
        let remote_sub = cx.subscribe_in(
            &remote_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.remote_value {
                        this.remote_value = value.clone();
                        this.sync_input_mask(window, cx);
                        this.dispatch_config(ConfigCommand::SetRemote(value), cx);
                    }
                }
            },
        );
        let value_sub = cx.subscribe_in(
            &value_input,
            window,
            |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.field_value {
                        this.field_value = value.clone();
                        this.sync_input_mask(window, cx);
                        this.commit_selected_field(window, cx);
                    }
                }
            },
        );
        Self {
            store,
            search_input,
            remote_input,
            value_input,
            search_value: String::new(),
            remote_value: String::new(),
            field_value: String::new(),
            selected_field: None,
            secret_values: BTreeMap::new(),
            exposed_command: None,
            _subscriptions: vec![search_sub, remote_sub, value_sub],
        }
    }

    fn dispatch_config(&mut self, command: ConfigCommand, cx: &mut Context<Self>) {
        self.store
            .update(cx, |store, cx| store.dispatch(Command::Config(command), cx));
    }

    pub(crate) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exposed_command = None;
        self.dispatch_config(ConfigCommand::Open, cx);
        self.sync_input_mask(window, cx);
    }

    /// Mirror the selected field's secret flag into the input's masked mode.
    fn sync_input_mask(&self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self
            .selected_field
            .as_ref()
            .and_then(|id| self.field_secret(id, cx))
            .unwrap_or(false);
        self.value_input
            .update(cx, |input, cx| input.set_masked(secret, window, cx));
    }

    fn field_secret(&self, id: &OptionId, cx: &mut App) -> Option<bool> {
        let state = self.store.read(cx).state();
        let backend = state.config().draft.as_ref()?.backend.as_str();
        state
            .config()
            .catalog
            .catalog()
            .and_then(|catalog| catalog.get(backend))
            .and_then(|spec| {
                spec.options
                    .iter()
                    .find(|option| OptionId::new(option) == *id)
            })
            .map(|option| option.is_secret())
    }

    /// A secret field is committed as a boolean flag only. Its typed value
    /// remains inside the masked input entity and is never copied into state.
    fn commit_selected_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected_field.clone() else {
            return;
        };
        let secret = self.field_secret(&id, cx).unwrap_or(false);
        if secret {
            let set = !self.field_value.is_empty();
            if set {
                self.secret_values
                    .insert(id.clone(), self.field_value.clone());
            } else {
                self.secret_values.remove(&id);
            }
            self.dispatch_config(ConfigCommand::SetSecret { id, set }, cx);
        } else {
            let value = self.field_value.clone();
            self.secret_values.remove(&id);
            self.dispatch_config(ConfigCommand::SetValue { id, value }, cx);
        }
        self.sync_input_mask(window, cx);
    }

    fn select_field(&mut self, id: OptionId, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_field = Some(id.clone());
        self.field_value.clear();
        self.value_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        let existing = self
            .store
            .read(cx)
            .state()
            .config()
            .draft
            .as_ref()
            .and_then(|draft| {
                if draft.secret_is_set(&id) {
                    None
                } else {
                    draft.values.get(&id).cloned()
                }
            });
        if let Some(value) = existing {
            self.field_value = value.clone();
            self.value_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
        } else if self.field_secret(&id, cx) == Some(false) {
            self.secret_values.remove(&id);
        }
        self.sync_input_mask(window, cx);
    }

    fn select_backend(&mut self, backend: String, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_field = None;
        self.field_value.clear();
        self.exposed_command = None;
        self.value_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dispatch_config(ConfigCommand::SelectBackend(backend), cx);
        self.sync_input_mask(window, cx);
    }

    fn apply_template(&mut self, backend: &str, cx: &mut Context<Self>) {
        let values = {
            let state = self.store.read(cx).state();
            let Some(catalog) = state.config().catalog.catalog() else {
                return;
            };
            match common_template_prefill(catalog, backend) {
                Ok((values, _skipped)) => values,
                Err(_) => return,
            }
        };
        self.dispatch_config(
            ConfigCommand::ApplyTemplate {
                backend: backend.to_owned(),
                values,
            },
            cx,
        );
    }

    fn expose_command(&mut self, cx: &mut Context<Self>) {
        let state = self.store.read(cx).state();
        let Some(draft) = state.config().draft.clone() else {
            return;
        };
        let catalog = state.config().catalog.catalog();
        let secrets = retained_secret_values(catalog, &draft, &self.secret_values);
        self.secret_values = secrets.clone();
        let Ok(command) = draft.full_command(&secrets) else {
            return;
        };
        self.exposed_command = Some(command);
        self.dispatch_config(ConfigCommand::ExposeCommand, cx);
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_field = None;
        self.field_value.clear();
        self.secret_values.clear();
        self.exposed_command = None;
        self.remote_value.clear();
        self.remote_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.value_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.search_value.clear();
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dispatch_config(ConfigCommand::Reset, cx);
    }
}

impl Render for AddCloudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.store.read(cx).state().clone();
        let config = state.config();
        let mut page = v_flex()
            .id("add-cloud-page")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p_6()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_lg().font_semibold().child("添加云端"))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(
                        "全部 rclone 后端 · schema 来自本机 rclone · 当前页面只生成内存草稿",
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(420.))
                            .child(Input::new(&self.search_input).small().cleanable(true)),
                    )
                    .child(
                        Button::new("add-cloud-reload")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .label("重新加载")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::Reload, cx)
                            })),
                    )
                    .child(
                        Button::new("add-cloud-reset")
                            .ghost()
                            .small()
                            .label("重置草稿")
                            .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
                    ),
            )
            .child(Alert::info("add-cloud-safety", CONFIG_SAFETY_NOTICE).title("安全边界"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(CONFIG_PATH_NOTICE),
            );

        match config.catalog.status() {
            crate::backend_config_model::ConfigStatus::Idle => {
                page = page.child(self.intro(cx));
            }
            crate::backend_config_model::ConfigStatus::Loading => {
                page = page.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(Spinner::new().small())
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("正在读取本机 rclone 的后端 schema…"),
                        ),
                );
            }
            crate::backend_config_model::ConfigStatus::Error => {
                let message = config
                    .catalog
                    .failure()
                    .map(|failure| failure.message())
                    .unwrap_or("无法读取后端列表。");
                page = page.child(
                    Alert::error("add-cloud-catalog-error", message).title("后端列表不可用"),
                );
            }
            crate::backend_config_model::ConfigStatus::Ready => {
                if config.catalog.rows().is_empty() {
                    page = page.child(
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("没有匹配的后end。请换一个关键词，或重新加载 schema。"),
                    );
                }
                page = page.child(self.catalog_and_form(cx, &state));
            }
        }
        page.into_any_element()
    }
}

impl AddCloudView {
    fn intro(&self, cx: &mut Context<Self>) -> AnyElement {
        card("通用后端配置", cx)
            .child(
                div()
                    .text_sm()
                    .child("点击“重新加载”读取 rclone 支持的所有后端。列表、模板和字段均来自本机 rclone 的真实 schema，不会硬编码云盘清单。"),
            )
            .child(
                Button::new("add-cloud-start")
                    .primary()
                    .small()
                    .label("加载后端列表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dispatch_config(ConfigCommand::Open, cx)
                    })),
            )
            .into_any_element()
    }

    fn catalog_and_form(&self, cx: &mut Context<Self>, state: &SessionState) -> AnyElement {
        let selected_secret = self
            .selected_field
            .as_ref()
            .and_then(|id| self.field_secret(id, cx))
            .unwrap_or(false);
        let theme = cx.theme();
        let config = state.config();
        let rows = config.catalog.rows();
        let mut list = v_flex().gap_1().p_2();
        let mut last_group = String::new();
        for row in rows {
            if last_group != row.group.label() {
                last_group = row.group.label();
                list = list.child(
                    div()
                        .pt_2()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(last_group.clone()),
                );
            }
            let selected = config
                .draft
                .as_ref()
                .is_some_and(|draft| draft.backend == row.name);
            let backend = row.name.clone();
            let id = SharedString::from(format!("add-cloud-backend-{}", row.name));
            list = list.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(row.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(row.description),
                            ),
                    )
                    .child(
                        Button::new(id)
                            .small()
                            .selected(selected)
                            .label(if selected { "已选择" } else { "配置" })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_backend(backend.clone(), window, cx)
                            })),
                    ),
            );
        }
        let mut left = card("全部后端", cx).child(list);
        left = left.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("常用模板置顶；其余按 Tier / 虚拟 / 别名 / 隐藏分组。"),
        );

        let mut right = card("配置草稿", cx);
        match &config.draft {
            None => {
                right = right.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("从左侧选择一个后端，字段会按它的 schema 渲染。"),
                );
            }
            Some(draft) => {
                if config.confirm {
                    return self.confirmation(cx, state);
                }
                let spec = config
                    .catalog
                    .catalog()
                    .and_then(|catalog| catalog.get(&draft.backend));
                let title = COMMON_TEMPLATES
                    .iter()
                    .find(|template| template.backend == draft.backend)
                    .map(|template| template.title.to_owned())
                    .unwrap_or_else(|| draft.backend.clone());
                right = right
                    .child(div().text_sm().font_semibold().child(title))
                    .child(
                        div().text_xs().text_color(theme.muted_foreground).child(
                            if let Some(guidance) = COMMON_TEMPLATES
                                .iter()
                                .find(|template| template.backend == draft.backend)
                            {
                                guidance.guidance
                            } else {
                                "按 schema 填写；高级字段可在下方开启。"
                            },
                        ),
                    );
                if let (Some(spec), Some(overview)) = (
                    config
                        .catalog
                        .catalog()
                        .and_then(|catalog| catalog.get(&draft.backend)),
                    config
                        .catalog
                        .catalog()
                        .and_then(|catalog| catalog.get(&draft.backend))
                        .and_then(|spec| spec.overview.as_ref()),
                ) {
                    right =
                        right
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "概览：{} · 层级 {} · 远端 {}",
                                    spec.name,
                                    overview.tier.as_deref().unwrap_or("未知"),
                                    overview.remote.as_deref().unwrap_or("—")
                                ),
                            ))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "功能：{}",
                                    if overview.features.is_empty() {
                                        "未提供".to_owned()
                                    } else {
                                        overview.features.join("、")
                                    }
                                ),
                            ))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!(
                                    "哈希：{}",
                                    if overview.hashes.is_empty() {
                                        "未提供".to_owned()
                                    } else {
                                        overview.hashes.join("、")
                                    }
                                ),
                            ));
                }
                for template in COMMON_TEMPLATES {
                    if template.backend == draft.backend {
                        right = right.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("{}：{}", template.title, template.guidance)),
                        );
                    }
                }
                let apply_template = draft.backend.clone();
                right = right.child(
                    Button::new("add-cloud-template")
                        .ghost()
                        .small()
                        .label("应用常用模板引导")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.apply_template(&apply_template, cx)
                        })),
                );
                right = right.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(div().w(px(180.)).text_sm().child("remote 名"))
                        .child(
                            div()
                                .w(px(320.))
                                .child(Input::new(&self.remote_input).small()),
                        ),
                );
                let remote_ok = valid_remote_name(&draft.remote);
                right = right.child(
                    div()
                        .text_xs()
                        .text_color(if remote_ok {
                            theme.muted_foreground
                        } else {
                            theme.danger
                        })
                        .child(if remote_ok {
                            "名称可用于应用独占配置（仅 a-z0-9_）。"
                        } else {
                            "名称无效：只使用小写字母、数字和下划线，且不能为空。"
                        }),
                );

                if let Some(spec) = spec {
                    let fields = form_fields(spec, draft.advanced);
                    let mut last_section: Option<FieldSection> = None;
                    for field in fields {
                        if last_section != Some(field.section) {
                            last_section = Some(field.section);
                            right = right.child(
                                div()
                                    .pt_2()
                                    .text_xs()
                                    .font_semibold()
                                    .child(field.section.label()),
                            );
                        }
                        let selected = self
                            .selected_field
                            .as_ref()
                            .is_some_and(|id| id == &field.id);
                        let value_state = if field.secret {
                            if draft.secret_is_set(&field.id) {
                                "已设置".to_owned()
                            } else {
                                "未设置".to_owned()
                            }
                        } else {
                            draft
                                .values
                                .get(&field.id)
                                .cloned()
                                .unwrap_or_else(|| "未填写".to_owned())
                        };
                        let id = field.id.clone();
                        let field_id = SharedString::from(format!(
                            "add-cloud-field-{}-{}",
                            field.id.provider.clone().unwrap_or_default(),
                            field.id.key
                        ));
                        right = right.child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(div().text_sm().child(field.id.label()))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(value_state),
                                        )
                                        .when_some(field.help, |this, help| {
                                            this.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(help),
                                            )
                                        }),
                                )
                                .child(
                                    Button::new(field_id)
                                        .ghost()
                                        .small()
                                        .selected(selected)
                                        .label(if selected { "编辑中" } else { "编辑" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.select_field(id.clone(), window, cx)
                                        })),
                                ),
                        );
                    }
                    right = right.child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(div().w(px(180.)).text_sm().child("字段值"))
                            .child(div().w(px(320.)).child({
                                let input = Input::new(&self.value_input).small().cleanable(true);
                                if selected_secret {
                                    input.content_type(InputContentType::Password).mask_toggle()
                                } else {
                                    input
                                }
                            })),
                    );
                }
                right = right.child(
                    Button::new("add-cloud-advanced")
                        .ghost()
                        .small()
                        .label(if draft.advanced {
                            "隐藏高级字段"
                        } else {
                            "显示高级字段"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dispatch_config(ConfigCommand::ToggleAdvanced, cx)
                        })),
                );
                let can_review = draft.can_confirm(
                    config
                        .catalog
                        .catalog()
                        .expect("draft exists only with a loaded catalog"),
                );
                right = right.child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("add-cloud-review")
                                .primary()
                                .small()
                                .label("检查并确认")
                                .disabled(!can_review)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dispatch_config(ConfigCommand::BeginReview, cx)
                                })),
                        )
                        .when(!can_review, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("请先填写必填字段并输入合法的 remote 名。"),
                            )
                        }),
                );
            }
        }
        h_flex()
            .w_full()
            .items_start()
            .gap_4()
            .child(left)
            .child(right)
            .into_any_element()
    }

    fn confirmation(&self, cx: &mut Context<Self>, state: &SessionState) -> AnyElement {
        let theme = cx.theme();
        let config = state.config();
        let draft = config.draft.as_ref().expect("confirmation needs a draft");
        let mut card_panel = card("写前确认", cx)
            .child(div().text_sm().child(format!(
                "后端：{} · remote：{}",
                draft.backend, draft.remote
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(CONFIG_PATH_NOTICE),
            );
        for value in draft.confirmation_values() {
            card_panel = card_panel.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div()
                            .w(px(240.))
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(value.id.label()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .child(SharedString::from(value.display)),
                    ),
            );
        }
        card_panel = card_panel
            .child(
                Alert::warning("add-cloud-exposure-warning", EXPOSURE_WARNING)
                    .title("明文暴露警告"),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("add-cloud-show-command")
                            .ghost()
                            .small()
                            .label(if config.command_exposed {
                                "已显示完整命令"
                            } else {
                                "显式显示完整命令"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.expose_command(cx))),
                    )
                    .child(
                        Button::new("add-cloud-back-form")
                            .ghost()
                            .small()
                            .label("返回修改")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::BackToForm, cx)
                            })),
                    ),
            );
        if config.command_exposed
            && let Some(command) = &self.exposed_command
        {
            let command = command.clone();
            card_panel = card_panel.child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .p_3()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .child(command.clone()),
                    )
                    .child(
                        Button::new("add-cloud-copy-command")
                            .small()
                            .icon(IconName::Copy)
                            .label("复制完整命令（有暴露风险）")
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            })),
                    ),
            );
        }
        card_panel = card_panel
            .child(
                Alert::warning("add-cloud-storage-warning", EXPOSURE_STORAGE_NOTICE)
                    .title("明文存储与 ps 暴露"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(WRITE_ACTION_NOTICE),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("add-cloud-confirm")
                            .primary()
                            .small()
                            .label("确认草稿")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dispatch_config(ConfigCommand::Confirm, cx)
                            })),
                    )
                    .when_some(config.confirmed.clone(), |this, confirmed| {
                        this.child(
                            Button::new("add-cloud-write-connect")
                                .primary()
                                .small()
                                .label(if config.sink.is_writing() {
                                    "写入并验证中…"
                                } else {
                                    "写入并连接"
                                })
                                .disabled(config.sink.is_writing())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(draft) =
                                        this.store.read(cx).state().config().draft.clone()
                                    else {
                                        return;
                                    };
                                    let catalog = this
                                        .store
                                        .read(cx)
                                        .state()
                                        .config()
                                        .catalog
                                        .catalog()
                                        .cloned();
                                    let secrets = retained_secret_values(
                                        catalog.as_ref(),
                                        &draft,
                                        &this.secret_values,
                                    );
                                    this.secret_values = secrets.clone();
                                    let pairs: Vec<_> = secrets.into_iter().collect();
                                    this.dispatch_config(
                                        ConfigCommand::WriteAndConnect { secrets: pairs },
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("待写入 remote：{}", confirmed.remote)),
                        )
                    }),
            );
        if let Some(failure) = config.sink.failure() {
            card_panel = card_panel.child(
                Alert::error("add-cloud-sink-failure", failure.message()).title("写入未成功"),
            );
        }
        if let Some(success) = config.sink.success() {
            card_panel = card_panel.child(
                Alert::success(
                    "add-cloud-sink-success",
                    format!("{success} 已写入应用独占配置并通过 live probe。现在可以进入浏览。"),
                )
                .title("连接已验证"),
            );
        }
        card_panel.into_any_element()
    }
}

fn card(title: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w(px(260.))
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted.opacity(0.35))
        .child(
            div()
                .text_sm()
                .font_semibold()
                .text_color(theme.foreground)
                .child(title),
        )
}
