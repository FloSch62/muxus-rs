//! Port of `tests/unit/server/sr-language-process-memory.test.ts`: the memory srpls holds.

use muxus_core::platform::Platform;
use muxus_session::sr_language::process_memory::{process_memory, tasklist_memory};

#[test]
fn reads_the_memory_column_of_tasklist_in_any_system_language() {
    assert_eq!(
        tasklist_memory("\"srpls.exe\",\"4242\",\"Console\",\"1\",\"432,104 K\"\r\n"),
        Some(432_104 * 1024)
    );
    assert_eq!(
        tasklist_memory("\"srpls.exe\",\"4242\",\"Konsole\",\"1\",\"432.104 K\"\r\n"),
        Some(432_104 * 1024)
    );
    assert_eq!(
        tasklist_memory("\"srpls.exe\",\"4242\",\"Console\",\"1\",\"432 104 Ko\"\r\n"),
        Some(432_104 * 1024)
    );
    assert_eq!(
        tasklist_memory("\"srpls.exe\",\"4242\",\"Services\",\"0\",\"8 K\""),
        Some(8 * 1024)
    );
}

#[test]
fn reads_nothing_when_tasklist_lists_no_process() {
    assert_eq!(
        tasklist_memory("INFO: No tasks are running which match the specified criteria.\r\n"),
        None
    );
    assert_eq!(
        tasklist_memory(
            "INFORMATION: Es werden keine Aufgaben mit den angegebenen Kriterien ausgeführt.\r\n"
        ),
        None
    );
    assert_eq!(tasklist_memory(""), None);
}

#[tokio::test]
async fn reads_the_memory_of_a_running_program_on_this_system() {
    let bytes = process_memory(std::process::id()).await;
    if matches!(
        Platform::current(),
        Platform::Linux | Platform::MacOs | Platform::Windows
    ) {
        let bytes = bytes.expect("the memory of this test");
        assert!(bytes > 1024 * 1024, "{bytes}");
        assert!(bytes < 64 * 1024 * 1024 * 1024, "{bytes}");
    } else {
        assert_eq!(bytes, None);
    }
}

#[tokio::test]
async fn reads_nothing_for_a_program_that_is_gone() {
    assert_eq!(process_memory((1 << 22) + 7).await, None);
}
