//! Choose a live folder before opening the existing copy approval dialog.
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    alert::Alert,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;
use olyvo_domain::CloudPath;

type OnChoose = Box<dyn Fn(CloudPath, &mut Window, &mut App)>;

struct Picker {
    accounts: Vec<CloudPath>,
    source: CloudPath,
    location: Option<CloudPath>,
    folders: Result<Option<Vec<CloudPath>>, ()>,
    choose: OnChoose,
}

impl Picker {
    fn visit(&mut self, path: CloudPath, cx: &mut Context<Self>) {
        self.location = Some(path.clone());
        self.folders = Ok(None);
        let target = path.clone();
        let read = cx.background_spawn(async move {
            crate::rclone_backend::list_location(&target).map(|rows| {
                rows.into_iter()
                    .filter(|row| row.is_dir)
                    .filter_map(|row| target.join(&row.name).ok())
                    .collect()
            })
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |picker, cx| {
                if picker.location.as_ref() == Some(&path) {
                    picker.folders = result.map(Some).map_err(|_| ());
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = v_flex().gap_2();
        let mut list = v_flex()
            .id("destination-folders")
            .max_h(px(260.))
            .overflow_y_scroll()
            .gap_1();
        let paths =
            if let Some(path) = self.location.clone() {
                let parent = (!path.is_root()).then(|| path.parent());
                body = body.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Button::new("destination-back")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .label(if parent.is_some() {
                                    "上一级"
                                } else {
                                    "选择账号"
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(path) = &parent {
                                        this.visit(path.clone(), cx);
                                    } else {
                                        this.location = None;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(path.to_string()),
                );
                match &self.folders {
                    Ok(Some(folders)) => {
                        if folders.is_empty() {
                            body = body.child("此位置没有子文件夹");
                        }
                        folders.clone()
                    }
                    Ok(None) => {
                        body = body.child("正在读取文件夹…");
                        Vec::new()
                    }
                    Err(()) => {
                        let retry = path.clone();
                        body = body
                            .child(Alert::warning(
                                "destination-failure",
                                "无法读取此位置。可以重试或返回选择其他文件夹。",
                            ))
                            .child(
                                Button::new("destination-retry")
                                    .small()
                                    .label("重新读取")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.visit(retry.clone(), cx)
                                    })),
                            );
                        Vec::new()
                    }
                }
            } else {
                body = body.child("选择目标账号");
                self.accounts.clone()
            };
        for path in paths {
            let label = if path.is_root() {
                olyvo_domain::account_label(path.remote())
            } else {
                path.relative_path()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            };
            let compatible = path.is_app_owned() == self.source.is_app_owned();
            let label = if compatible {
                label
            } else {
                format!("{label} · 配置来源不同")
            };
            list = list.child(
                Button::new(SharedString::from(path.to_string()))
                    .ghost()
                    .small()
                    .icon(if path.is_root() {
                        IconName::Cloud
                    } else {
                        IconName::Folder
                    })
                    .label(label)
                    .disabled(!compatible)
                    .on_click(cx.listener(move |this, _, _, cx| this.visit(path.clone(), cx))),
            );
        }
        let allowed = self
            .location
            .as_ref()
            .is_some_and(|path| path != &self.source)
            && matches!(self.folders, Ok(Some(_)));
        body.child(list).child(
            Button::new("destination-preview")
                .primary()
                .label("预览复制")
                .disabled(!allowed)
                .on_click(cx.listener(move |this, _, window, cx| {
                    if allowed && let Some(path) = this.location.clone() {
                        window.close_dialog(cx);
                        (this.choose)(path, window, cx);
                    }
                })),
        )
    }
}

pub(crate) fn open(
    source: CloudPath,
    remotes: Vec<String>,
    suggested: Option<CloudPath>,
    window: &mut Window,
    cx: &mut App,
    choose: impl Fn(CloudPath, &mut Window, &mut App) + 'static,
) {
    let accounts: Vec<_> = remotes
        .iter()
        .filter_map(|name| CloudPath::root(name).ok())
        .collect();
    let suggested = suggested.filter(|path| {
        path.is_app_owned() == source.is_app_owned()
            && accounts.iter().any(|root| root.remote() == path.remote())
    });
    let view = cx.new(|cx| {
        let mut picker = Picker {
            accounts,
            source,
            location: None,
            folders: Ok(None),
            choose: Box::new(choose),
        };
        if let Some(path) = suggested {
            picker.visit(path, cx);
        }
        picker
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title("复制到…").w(px(520.)).child(view.clone())
    });
}
