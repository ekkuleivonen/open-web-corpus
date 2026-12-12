use crate::{
    Connections,
    connection::{Choices, Target},
};
use tauri::{
    AppHandle, Manager, State,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
};

const ID: &str = "connections";

pub fn open(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        app.show()?;
        window.unminimize()?;
        window.show()?;
        window.set_focus()?;
    }
    Ok(())
}

fn label(target: &Target) -> String {
    let computer = target.ssh.as_deref().unwrap_or("This computer");
    let mut text = format!("{computer} · {}", target.network);
    if let Some(path) = &target.data {
        text.push_str(&format!(" · {path}"));
    }
    text.replace('&', "&&")
}

fn menu(
    app: &AppHandle,
    choices: Choices,
    status: &str,
    busy: bool,
) -> tauri::Result<Menu<tauri::Wry>> {
    let generation = choices.generation;
    let menu = Menu::new(app)?;
    let add = |id: &str, text: &str, enabled| {
        menu.append(&MenuItem::with_id(app, id, text, enabled, None::<&str>)?)
    };
    let separator = || menu.append(&PredefinedMenuItem::separator(app)?);
    add("owc-open", "Open Window", true)?;
    separator()?;
    let selected = choices.selected.as_ref();
    let title = match selected {
        Some(target) => format!("{status} · {}", label(target)),
        None => "Disconnected".into(),
    };
    add("owc-state", &title, false)?;
    if !choices.saved.is_empty() {
        add("owc-connect", "Connect to", false)?;
        for (index, saved) in choices.saved.iter().enumerate() {
            let active = status == "Connected" && selected == Some(&saved.target);
            let text = label(&saved.target);
            let text = if active { format!("✓ {text}") } else { text };
            add(
                &format!("tray:{generation}:{index}"),
                &text,
                !busy && !active,
            )?;
        }
    }
    add(
        &format!("tray:{generation}:disconnect"),
        "Disconnect",
        !busy && selected.is_some(),
    )?;
    separator()?;
    add("owc-quit", "Quit Open Web Corpus", true)?;
    Ok(menu)
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    TrayIconBuilder::with_id(ID)
        .icon_templated(tauri::include_image!("icons/menu.png"))
        .tooltip("Open Web Corpus")
        .menu(&menu(
            app,
            app.state::<Connections>().snapshot(),
            "Connecting",
            true,
        )?)
        .build(app)?;
    Ok(())
}

#[tauri::command]
pub fn update_menu_bar(
    app: AppHandle,
    state: State<'_, Connections>,
    generation: u64,
    status: String,
    busy: bool,
) -> tauri::Result<()> {
    let choices = state.snapshot();
    if choices.generation == generation
        && let Some(tray) = app.tray_by_id(ID)
    {
        tray.set_menu(Some(menu(&app, choices, &status, busy)?))?;
    }
    Ok(())
}
