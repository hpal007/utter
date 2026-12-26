//! `utter` finds the app's settings by `paths::config_dir`; the app keeps them in Tauri's
//! `app_config_dir`. The two must name the same folder for both identifiers.

use tauri::Manager;

#[test]
fn utter_and_the_app_name_one_config_folder() {
    for conf in ["tauri.conf.json", "tauri.dev.conf.json"] {
        let text = std::fs::read_to_string(conf).expect("the config reads");
        let config: serde_json::Value = serde_json::from_str(&text).expect("the config is JSON");
        let identifier = config["identifier"].as_str().expect("an identifier");
        // An override would move Tauri's folder away from the rule `utter` follows.
        assert!(
            config["app"]["appDirectoriesOverride"].is_null(),
            "{conf} overrides the app's folders"
        );
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = identifier.to_owned();
        let app = tauri::test::mock_builder()
            .build(context)
            .expect("the mock app builds");
        assert_eq!(
            app.path().app_config_dir().ok(),
            utter_common::paths::config_dir(identifier),
            "{conf}"
        );
    }
}
