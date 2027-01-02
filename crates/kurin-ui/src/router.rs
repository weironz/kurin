#![allow(unreachable_code)]

use dioxus::prelude::*;

use crate::components::shell::AppShell;
use crate::pages::about::AboutPage;
use crate::pages::addons::AddonsPage;
use crate::pages::cluster_detail::ClusterDetailPage;
use crate::pages::clusters::ClustersPage;
use crate::pages::new_cluster::NewClusterPage;
use crate::pages::operation_detail::OperationDetailPage;
use crate::pages::operations::OperationsPage;
use crate::pages::packages::PackagesPage;

/// Application routes. `/clusters/new` MUST stay declared before `/clusters/:name` so the
/// static segment matches before the dynamic parameter.
#[derive(Routable, Clone, Debug, PartialEq)]
pub enum Route {
    #[layout(AppShell)]
        #[route("/")]
        ClustersPage {},
        #[route("/clusters/new")]
        NewClusterPage {},
        #[route("/clusters/:name")]
        ClusterDetailPage { name: String },
        #[route("/clusters/:name/addons")]
        AddonsPage { name: String },
        #[route("/operations")]
        OperationsPage {},
        #[route("/operations/:id")]
        OperationDetailPage { id: String },
        #[route("/packages")]
        PackagesPage {},
        #[route("/about")]
        AboutPage {},
    #[end_layout]
    #[route("/:..segments")]
    NotFoundRedirect { segments: Vec<String> },
}

#[component]
fn NotFoundRedirect(segments: Vec<String>) -> Element {
    let _ = segments;
    let nav = use_navigator();
    use_effect(move || {
        nav.replace(Route::ClustersPage {});
    });
    rsx! {}
}
