use std::process::{Command, Output};

/// A test thread can fork while another thread is copying its private
/// executable. Linux rejects exec until the inherited writer closes.
/// Retry only that pre-exec error. Never replay a command that ran.
#[track_caller]
pub fn output(command: &mut Command) -> Output {
    for _ in 0..50 {
        match command.output() {
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            output => return output.unwrap(),
        }
    }
    panic!("the copied executable stayed busy");
}
