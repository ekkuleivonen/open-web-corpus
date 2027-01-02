use tauri::{
    AppHandle, Manager,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
};

const ID: &str = "connections";

pub fn open(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "macos")]
        app.show()?;
        window.unminimize()?;
        window.show()?;
        window.set_focus()?;
    }
    Ok(())
}

fn menu(app: &AppHandle, status: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let item = |id, text, enabled| MenuItem::with_id(app, id, text, enabled, None::<&str>);
    Menu::with_items(
        app,
        &[
            &item("owc-state", status, false)?,
            &PredefinedMenuItem::separator(app)?,
            &item("owc-open", "Open Window", true)?,
            &item("owc-quit", "Quit Open Web Corpus", true)?,
        ],
    )
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    #[cfg(target_os = "macos")]
    {
        TrayIconBuilder::with_id(ID)
            .icon_templated(tauri::include_image!("icons/menu.png"))
            .tooltip("Open Web Corpus")
            .menu(&menu(app, "Opening…")?)
            .build(app)?;
    }
    #[cfg(target_os = "windows")]
    {
        TrayIconBuilder::with_id(ID)
            .icon(tauri::include_image!("icons/32x32.png"))
            .tooltip("Open Web Corpus")
            .menu(&menu(app, "Opening…")?)
            .show_menu_on_left_click(false)
            .on_tray_icon_event(|tray, event| {
                if let tauri::tray::TrayIconEvent::Click {
                    button: tauri::tray::MouseButton::Left,
                    button_state: tauri::tray::MouseButtonState::Up,
                    ..
                } = event
                    && let Err(error) = open(tray.app_handle())
                {
                    eprintln!("Could not open window: {error}");
                }
            })
            .build(app)?;
    }
    Ok(())
}

#[tauri::command]
pub fn update_menu_bar(app: AppHandle, status: String) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id(ID) {
        tray.set_menu(Some(menu(&app, &status)?))?;
    }
    Ok(())
}
