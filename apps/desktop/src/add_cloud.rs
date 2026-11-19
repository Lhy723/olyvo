//! Universal add-cloud page: catalog browsing, schema-driven draft editing and
//! an explicit confirmation step. Secret input lives only in masked GPUI input
//! state; the session never receives a secret value.

use crate::backend_config_model::{
    COMMON_TEMPLATES, CONFIG_PATH_NOTICE, ConfigCommand, ConfigDraft, EXPOSURE_STORAGE_NOTICE,
    EXPOSURE_WARNING, FieldSection, OptionId, WRITE_ACTION_NOTICE, common_template_prefill,
    form_fields, retained_secret_values, valid_remote_name,
};
use crate::session::{Command, SessionState};
use crate::store::SessionStore;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _,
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
    fields: BTreeMap<OptionId, (Entity<InputState>, Subscription)>,
    all_types: bool,
    name_blurred: bool,
    owner: crate::session::TabId,
    search_value: String,
    remote_value: String,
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
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Blur) && !this.remote_value.is_empty() {
                    this.name_blurred = true;
                    cx.notify();
                }
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    if value != this.remote_value {
                        this.remote_value = value.clone();
                        this.dispatch_config(ConfigCommand::SetRemote(value), cx);
                    }
                }
            },
        );
        let owner = store.read(cx).active_tab_id();
        Self {
            store,
            search_input,
            remote_input,
            fields: BTreeMap::new(),
            all_types: false,
            name_blurred: false,
            owner,
            search_value: String::new(),
            remote_value: String::new(),
            secret_values: BTreeMap::new(),
            exposed_command: None,
            _subscriptions: vec![search_sub, remote_sub],
        }
    }

    fn dispatch_config(&mut self, command: ConfigCommand, cx: &mut Context<Self>) {
        if self.store.read(cx).active_tab_id() != self.owner {
            return;
        }
        self.store
            .update(cx, |store, cx| store.dispatch(Command::Config(command), cx));
    }

    pub(crate) fn open(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.exposed_command = None;
        self.dispatch_config(ConfigCommand::Open, cx);
    }

    fn select_backend(&mut self, backend: String, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_form(window, cx);
        self.dispatch_config(ConfigCommand::SelectBackend(backend), cx);
    }

    fn clear_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fields.clear();
        self.secret_values.clear();
        self.exposed_command = None;
        self.name_blurred = false;
        self.remote_value.clear();
        self.remote_input
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn prepare_fields(
        &mut self,
        state: &SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = state.config();
        let Some(draft) = &config.draft else {
            self.fields.clear();
            return;
        };
        let Some(spec) = config.catalog.catalog().and_then(|c| c.get(&draft.backend)) else {
            return;
        };
        for field in form_fields(spec, draft.advanced) {
            let id = field.id;
            if self.fields.contains_key(&id) {
                continue;
            }
            let secret = field.secret;
            let value = if secret {
                self.secret_values.get(&id)
            } else {
                draft.values.get(&id)
            }
            .cloned()
            .unwrap_or_default();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(secret)
                    .placeholder(field_label(&id))
                    .default_value(value)
            });
            let key = id.clone();
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, _, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let value = input.read(cx).value().to_string();
                    this.exposed_command = None;
                    if secret {
                        let set = !value.is_empty();
                        if set {
                            this.secret_values.insert(key.clone(), value);
                        } else {
                            this.secret_values.remove(&key);
                        }
                        this.dispatch_config(
                            ConfigCommand::SetSecret {
                                id: key.clone(),
                                set,
                            },
                            cx,
                        );
                    } else {
                        this.dispatch_config(
                            ConfigCommand::SetValue {
                                id: key.clone(),
                                value,
                            },
                            cx,
                        );
                    }
                },
            );
            self.fields.insert(id, (input, sub));
        }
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
        self.fields.clear();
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
        self.clear_form(window, cx);
        self.search_value.clear();
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.dispatch_config(ConfigCommand::Reset, cx);
    }
}

impl Render for AddCloudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(cx).state().clone();
        self.prepare_fields(&state, window, cx);
        let config = state.config();
        let mut page = v_flex()
            .id("add-cloud-page")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p_6()
            .gap_4();

        match config.catalog.status() {
            crate::backend_config_model::ConfigStatus::Idle => {
                page = page
                    .child(page_title(cx))
                    .child(self.toolbar_and_notices(cx))
                    .child(self.intro(cx));
            }
            crate::backend_config_model::ConfigStatus::Loading => {
                page = page
                    .child(page_title(cx))
                    .child(self.toolbar_and_notices(cx));
                let theme = cx.theme();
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
                page = page
                    .child(page_title(cx))
                    .child(self.toolbar_and_notices(cx))
                    .child(
                        Alert::error("add-cloud-catalog-error", message).title("后端列表不可用"),
                    );
            }
            crate::backend_config_model::ConfigStatus::Ready => match &config.draft {
                None => {
                    page = page
                        .child(page_title(cx))
                        .child(self.toolbar_and_notices(cx));
                    if config.catalog.rows().is_empty() {
                        let theme = cx.theme();
                        page = page.child(
                            div()
                                .p_4()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("没有匹配的服务。请换一个关键词，或重新加载 schema。"),
                        );
                    }
                    page = page.child(self.backend_list_page(cx, &state));
                }
                Some(draft) => {
                    if config.confirm {
                        page = page.child(self.confirmation(cx, &state));
                    } else {
                        page = page.child(self.backend_form_page(cx, &state, draft));
                    }
                }
            },
        }
        page.into_any_element()
    }
}

fn page_title(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_1()
        .child(div().text_lg().font_semibold().child("你要连接哪个服务？"))
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("从本机支持的服务中选择，填写连接信息。"),
        )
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

    fn toolbar_and_notices(&self, cx: &mut Context<Self>) -> Div {
        h_flex().flex_1().flex_col().gap_4().child(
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
    }

    fn backend_list_page(&self, cx: &mut Context<Self>, state: &SessionState) -> AnyElement {
        let theme = cx.theme();
        let config = state.config();
        let rows = config.catalog.rows();
        let mut list = v_flex().gap_1().p_2();
        let mut last_group = String::new();
        let expanded = self.all_types || !self.search_value.trim().is_empty();
        for row in rows {
            if !expanded && !matches!(row.name.as_str(), "webdav" | "s3" | "sftp" | "ftp") {
                continue;
            }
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
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .child(self.backend_title(&row.name)),
                            )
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
                            .label(format!("连接 {}", self.backend_title(&backend)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_backend(backend.clone(), window, cx)
                            })),
                    ),
            );
        }
        card(
            if expanded {
                "全部类型"
            } else {
                "常用服务"
            },
            cx,
        )
        .child(list)
        .child(
            Button::new("all-backends")
                .ghost()
                .small()
                .label(if self.all_types {
                    "显示常用服务"
                } else {
                    "全部类型"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.all_types = !this.all_types;
                    cx.notify();
                })),
        )
        .into_any_element()
    }

    fn backend_form_page(
        &self,
        cx: &mut Context<Self>,
        state: &SessionState,
        draft: &ConfigDraft,
    ) -> AnyElement {
        let theme = cx.theme();
        let config = state.config();
        let mut form = card("配置草稿", cx)
            .child(
                Button::new("add-cloud-back-to-list")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .label("返回后端列表")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.back_to_backend_list(window, cx)),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child(self.backend_title(&draft.backend)),
            )
            .child(
                div().text_xs().text_color(theme.muted_foreground).child(
                    COMMON_TEMPLATES
                        .iter()
                        .find(|template| template.backend == draft.backend)
                        .map(|template| template.guidance)
                        .unwrap_or("按 schema 填写；高级字段可在下方开启。"),
                ),
            );
        let apply_template = draft.backend.clone();
        form = form.child(
            Button::new("add-cloud-template")
                .ghost()
                .small()
                .label("应用常用模板引导")
                .on_click(
                    cx.listener(move |this, _, _, cx| this.apply_template(&apply_template, cx)),
                ),
        );
        form = form.child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().w(px(180.)).text_sm().child("账号名称"))
                .child(
                    div()
                        .w(px(320.))
                        .child(Input::new(&self.remote_input).small()),
                ),
        );
        let remote_ok = valid_remote_name(&draft.remote);
        form = form.child(
            div()
                .text_xs()
                .text_color(if remote_ok || !self.name_blurred {
                    theme.muted_foreground
                } else {
                    theme.danger
                })
                .child(if remote_ok || !self.name_blurred {
                    "使用小写字母、数字或下划线，例如 work_drive。"
                } else {
                    "名称无效：只使用小写字母、数字和下划线，且不能为空。"
                }),
        );

        if let Some(spec) = config
            .catalog
            .catalog()
            .and_then(|catalog| catalog.get(&draft.backend))
        {
            let fields = form_fields(spec, draft.advanced);
            let mut last_section: Option<FieldSection> = None;
            for field in fields {
                if last_section != Some(field.section) {
                    last_section = Some(field.section);
                    form = form.child(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_semibold()
                            .child(field.section.label()),
                    );
                }
                let Some((input, _)) = self.fields.get(&field.id) else {
                    continue;
                };
                let editor = Input::new(input).small();
                let editor = if field.secret {
                    editor.content_type(InputContentType::Password)
                } else {
                    editor
                };
                form = form.child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .child(div().w(px(180.)).text_sm().child(field_label(&field.id)))
                        .child(div().flex_1().min_w_0().child(editor))
                        .when_some(field.help, |row, help| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "help-{}",
                                    field.id.label()
                                )))
                                .ghost()
                                .small()
                                .label("?")
                                .tooltip(help),
                            )
                        }),
                );
            }
        }
        form = form.child(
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
        form = form.child(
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
        form.into_any_element()
    }

    fn backend_title(&self, backend: &str) -> String {
        COMMON_TEMPLATES
            .iter()
            .find(|template| template.backend == backend)
            .map(|template| template.title.to_owned())
            .unwrap_or_else(|| backend.to_owned())
    }

    fn back_to_backend_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Returning to the list page discards the in-memory draft together
        // with every view-side value: secret input text, field selection and
        // both line inputs.
        self.clear_form(window, cx);
        self.dispatch_config(ConfigCommand::DeselectBackend, cx);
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

fn field_label(id: &OptionId) -> String {
    if id.provider.is_some() {
        return id.label();
    }
    match id.key.as_str() {
        "url" => "服务器地址".into(),
        "host" => "主机地址".into(),
        "user" => "用户名".into(),
        "pass" | "password" => "密码".into(),
        _ => id.label(),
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
