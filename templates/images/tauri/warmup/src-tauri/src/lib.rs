//! 이미지를 만들 때 받아 둔 크레이트로 Tauri 앱이 빌드되는지 확인하는 작은 앱. 이미지에는 남지 않는다.

/// 화면에서 부르는 명령. 로직은 순수 함수로 두어 창 없이 테스트한다.
#[tauri::command]
fn greet(name: &str) -> String {
    greeting(name)
}

pub fn greeting(name: &str) -> String {
    format!("안녕하세요, {name}")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![greet])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greets() {
        assert_eq!(greeting("Tauri"), "안녕하세요, Tauri");
    }
}
