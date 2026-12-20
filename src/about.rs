use enzui_widgets::about_dialog::AppAbout;

pub(crate) const INFO: AppAbout = AppAbout {
    name: "Task Manager",
    icon: include_bytes!("../assets/dev.enzim.TaskManager.svg"),
    description: "Monitor system performance and manage processes.",
    version: env!("CARGO_PKG_VERSION"),
    license: env!("CARGO_PKG_LICENSE"),
    repository: env!("CARGO_PKG_REPOSITORY"),
};
