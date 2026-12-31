//! The text of the window that does not come with its data. app.slint holds
//! no text of its own, so that all of it is looked up in the one catalogue.

use lsu_core::tr;

use crate::Texts;

/// Every label, heading and hint of the window, in the active language.
pub fn texts() -> Texts {
    Texts {
        // An entry of the list of pages at the left of the window.
        nav_overview: tr!("menu" => "Overview").into(),
        nav_plugins: tr!("menu" => "Plugins").into(),
        nav_apps: tr!("menu" => "Apps").into(),
        nav_tools: tr!("menu" => "Tools").into(),
        nav_log: tr!("menu" => "Log").into(),

        // The heading of the Overview page when Wine, the Wine prefix and Winecarte are installed.
        installed: tr!("heading" => "Installed").into(),
        not_installed: tr!("heading" => "Not installed").into(),
        installed_hint: tr!(
            "Wine, the Wine prefix and Winecarte are installed. Add programs on the Plugins page."
        )
        .into(),
        not_installed_hint: tr!(
            "Install Wine, the Wine prefix and Winecarte, then add programs on the Plugins page."
        )
        .into(),
        // A field is the name in front of a value, as in "Install directory  /opt/lsu".
        install_directory: tr!("field" => "Install directory").into(),
        // How the install is laid out, which the value beside it says.
        layout: tr!("field" => "Layout").into(),
        update: tr!("button" => "Update").into(),
        // The label of a button. One that ends in "..." asks a question first.
        install: tr!("button" => "Install").into(),
        install_details: tr!("heading" => "Install details").into(),

        add_source: tr!("button" => "Add from URL or path...").into(),
        update_all: tr!("button" => "Update all").into(),
        // Reads the list beside it again.
        reload: tr!("button" => "Reload").into(),
        nothing_installed: tr!("Nothing is installed yet. Click Install on the Overview page.")
            .into(),
        loading_plugins: tr!("Loading plugins...").into(),
        no_plugin_selected: tr!("No plugin selected").into(),
        add: tr!("button" => "Add").into(),
        switch: tr!("button" => "Switch branch or tag...").into(),
        remove_ask: tr!("button" => "Remove...").into(),
        // Stands over the actions of a plugin, which are commands the plugin offers.
        actions: tr!("heading" => "Actions").into(),
        run: tr!("button" => "Run").into(),
        // Runs an action of a plugin after asking for its arguments.
        with_arguments: tr!("button" => "With arguments...").into(),

        apps_hint: tr!("Programs in the Wine prefix, started with winehub.").into(),
        no_apps: tr!("No apps found. Add programs on the Plugins page.").into(),
        start: tr!("button" => "Start").into(),

        // An entry of a menu. One that ends in "..." asks a question first.
        winecfg: tr!("menu" => "Wine configuration").into(),
        winecfg_detail: tr!("Run winecfg in the Wine prefix.").into(),
        open: tr!("button" => "Open").into(),
        regedit: tr!("menu" => "Registry editor").into(),
        regedit_detail: tr!("Run regedit in the Wine prefix.").into(),
        wine_command: tr!("menu" => "Run Wine command").into(),
        wine_command_detail: tr!("Run a command with the bundled Wine.").into(),
        run_ask: tr!("button" => "Run...").into(),
        stop_wineserver: tr!("menu" => "Stop wineserver").into(),
        stop_wineserver_detail: tr!("Stop all programs running in the Wine prefix.").into(),
        stop_ask: tr!("button" => "Stop...").into(),
        hidraw_devices: tr!("heading" => "Hidraw devices").into(),
        hidraw_list: tr!("menu" => "List devices").into(),
        hidraw_list_detail: tr!(
            "List the USB devices that Wine reads through hidraw instead of SDL."
        )
        .into(),
        show: tr!("button" => "Show").into(),
        hidraw_add: tr!("menu" => "Add device").into(),
        hidraw_add_detail: tr!(
            "Add a device by vendor and product ID. The change takes effect when wineserver next starts."
        )
        .into(),
        add_ask: tr!("button" => "Add...").into(),
        hidraw_remove: tr!("menu" => "Remove device").into(),
        hidraw_remove_detail: tr!("Remove a device from the hidraw list.").into(),
        maintenance: tr!("heading" => "Maintenance").into(),
        fix_launchers: tr!("menu" => "Repair desktop launchers").into(),
        fix_launchers_detail: tr!(
            "Create missing launchers and update existing ones to use the bundled Wine."
        )
        .into(),
        repair: tr!("button" => "Repair").into(),
        migrate: tr!("menu" => "Migrate to XDG directories").into(),
        migrate_detail: tr!("Move a portable install into the XDG directories.").into(),
        migrate_ask: tr!("button" => "Migrate...").into(),
        check_updates: tr!("menu" => "Check for updates").into(),
        check_updates_detail: tr!("Compare the installed version with the latest release.").into(),
        check: tr!("button" => "Check").into(),
        update_lsu: tr!("menu" => "Update lsu").into(),
        update_lsu_detail: tr!("Update lsu, lsu-tui and lsu-gui to the latest release.").into(),
        // Stands over the settings of the programs themselves.
        interface: tr!("heading" => "Interface").into(),
        language: language().into(),

        // Stands on the Log page where the title of a job would be.
        no_job: tr!("No job has run yet").into(),
        stop: stop().into(),
        working: tr!("Working...").into(),
        // Copies the text selected in the log.
        copy: tr!("menu" => "Copy").into(),
        select_all: tr!("menu" => "Select all").into(),
        summary: tr!("heading" => "Summary").into(),
        // A checkbox. While it is ticked the log scrolls to each new line.
        auto_scroll: tr!("Auto-scroll").into(),
        copy_log: tr!("button" => "Copy log").into(),
        show_log: tr!("button" => "Show log").into(),
    }
}

/// The name of the setting that picks the language.
pub fn language() -> &'static str {
    // The name of the setting whose values are the languages lsu can use.
    tr!("field" => "Language")
}

/// The button that ends what is running.
pub fn stop() -> &'static str {
    tr!("button" => "Stop")
}

/// The button of a dialog that goes ahead with what was typed or picked.
pub fn ok() -> &'static str {
    tr!("button" => "OK")
}

/// The button that backs out of a dialog. `stopping` is for the dialog that
/// asks whether to stop the job.
pub fn cancel(stopping: bool) -> &'static str {
    if stopping {
        // Answers no to the question whether to stop the running job.
        tr!("button" => "Keep running")
    } else {
        tr!("button" => "Cancel")
    }
}

pub fn yes() -> &'static str {
    tr!("button" => "Yes")
}

pub fn no() -> &'static str {
    tr!("button" => "No")
}

/// What the top of the window says when `lsu` is missing, else nothing.
pub fn notice(has_lsu: bool) -> &'static str {
    if has_lsu {
        ""
    } else {
        tr!("lsu not found next to lsu-gui or on PATH. Install, plugins and launcher repair require lsu.")
    }
}

/// How the job stands, by the number app.slint knows its state as.
pub fn job_result(state: i32, stopping: bool) -> &'static str {
    if stopping {
        return tr!("status" => "Stopping...");
    }
    match state {
        // A status says how the last job stands. It is shown beside the job's title.
        1 => tr!("status" => "Running"),
        2 => tr!("status" => "Done"),
        3 => tr!("status" => "Finished with errors"),
        4 => tr!("status" => "Failed"),
        5 => tr!("status" => "No changes made"),
        6 => tr!("status" => "Cancelled"),
        7 => tr!("status" => "Stopped"),
        _ => "",
    }
}

/// The line at the foot of the window.
pub fn status(state: i32, stopping: bool, title: &str, has_lsu: bool) -> String {
    match state {
        // Shown at the foot of the window before any job has run.
        0 if has_lsu => tr!("status" => "Ready").to_owned(),
        0 => tr!("status" => "lsu not found").to_owned(),
        // The title of the last job and how it stands, as in "Update lsu: Running".
        _ => tr!(
            "status" => "{job}: {result}",
            job = title,
            result = job_result(state, stopping)
        ),
    }
}
