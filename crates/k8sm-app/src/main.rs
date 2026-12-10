use gpui_kit::*;
use k8sm_app::backend::Backend;
use k8sm_app::env;
use k8sm_app::view::AppView;
use k8sm_core::runner::RunEnv;

fn main() {
    // Resolve PATH before anything else: apps started from Finder don't get
    // the login shell's PATH, so kubectl/kind from Homebrew would be missing.
    let path = env::login_shell_path().or_else(|| std::env::var("PATH").ok());
    let kubeconfig = k8sm_kube::resolve_kubeconfig_path();
    let run_env = RunEnv { kubeconfig: kubeconfig.clone(), path };

    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        let (tx, rx) = async_channel::unbounded();
        let backend = Backend::new(tx, run_env, kubeconfig, env::data_dir());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(None, size(px(1440.), px(920.)), cx)),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| AppView::new(backend, rx, true, window, cx)))
            .detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
