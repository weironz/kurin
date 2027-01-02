use dioxus::prelude::*;

use crate::app::SessionContext;
use crate::i18n::{set_locale, t, use_locale, Locale};
use crate::platform::{api_fetch_empty, HttpMethod};
use crate::router::Route;

fn nav_active(current: &Route, section: &str) -> bool {
    match section {
        "clusters" => matches!(
            current,
            Route::ClustersPage {}
                | Route::NewClusterPage {}
                | Route::ClusterDetailPage { .. }
                | Route::AddonsPage { .. }
        ),
        "operations" => matches!(
            current,
            Route::OperationsPage {} | Route::OperationDetailPage { .. }
        ),
        "packages" => matches!(current, Route::PackagesPage {}),
        "about" => matches!(current, Route::AboutPage {}),
        _ => false,
    }
}

#[component]
pub fn AppShell() -> Element {
    let locale = use_locale();
    let route = use_route::<Route>();
    let mut session = use_context::<SessionContext>();
    let mut logging_out = use_signal(|| false);

    let on_locale_change = move |ev: FormEvent| {
        if let Some(next) = Locale::from_str(&ev.value()) {
            set_locale(next);
        }
    };

    let on_logout = move |_| {
        if *logging_out.read() {
            return;
        }
        logging_out.set(true);
        spawn(async move {
            let _ = api_fetch_empty(HttpMethod::Delete, "/api/v1/session", &[], None).await;
            session.info.set(None);
            logging_out.set(false);
        });
    };

    let clusters_cls = if nav_active(&route, "clusters") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let ops_cls = if nav_active(&route, "operations") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let pkgs_cls = if nav_active(&route, "packages") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };
    let about_cls = if nav_active(&route, "about") {
        "app-nav-link active"
    } else {
        "app-nav-link"
    };

    rsx! {
        div { class: "app-shell",
            header { class: "app-header",
                h1 { class: "app-header-title", "{t(\"app.title\")}" }
                div { class: "app-header-actions",
                    select {
                        class: "locale-select",
                        aria_label: "{t(\"app.language\")}",
                        "data-testid": "locale-switch",
                        value: "{locale.as_str()}",
                        onchange: on_locale_change,
                        option { value: "zh-CN", selected: locale == Locale::ZhCn, "中文" }
                        option { value: "en", selected: locale == Locale::En, "English" }
                    }
                    button {
                        class: "btn btn-text",
                        r#type: "button",
                        disabled: *logging_out.read(),
                        onclick: on_logout,
                        "{t(\"common.logout\")}"
                    }
                }
            }
            div { class: "app-body",
                aside { class: "app-sider",
                    nav { class: "app-nav",
                        Link {
                            class: "{clusters_cls}",
                            to: Route::ClustersPage {},
                            "{t(\"nav.clusters\")}"
                        }
                        Link {
                            class: "{ops_cls}",
                            to: Route::OperationsPage {},
                            "{t(\"nav.operations\")}"
                        }
                        Link {
                            class: "{pkgs_cls}",
                            to: Route::PackagesPage {},
                            "{t(\"nav.packages\")}"
                        }
                        Link {
                            class: "{about_cls}",
                            to: Route::AboutPage {},
                            "{t(\"nav.about\")}"
                        }
                    }
                }
                main { class: "app-content",
                    Outlet::<Route> {}
                }
            }
        }
    }
}
