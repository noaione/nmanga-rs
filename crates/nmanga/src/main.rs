use std::process::ExitCode;

#[cfg(target_os = "macos")]
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    nmanga::run()
}
