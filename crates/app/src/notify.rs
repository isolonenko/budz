//! Desktop notifications for new messages.

/// Shows a system notification without blocking the UI thread.
pub fn show(title: String, body: String) {
    std::thread::spawn(move || {
        #[cfg(target_os = "macos")]
        {
            // Unbundled dev builds have no bundle id; borrow ours from the .app.
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                let _ = notify_rust::set_application("win.budz.gamebudz");
            });
        }
        if std::env::var_os("BUDZ_DEBUG_NOTIFY").is_some() {
            eprintln!("budz: notify: {title}: {body}");
        }
        let result = notify_rust::Notification::new()
            .appname("GameBudz")
            .summary(&title)
            .body(&body)
            .show();
        if let Err(e) = result {
            eprintln!("budz: notification: {e}");
        }
    });
}
