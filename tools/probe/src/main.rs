#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::main();
    #[cfg(not(windows))]
    eprintln!("probe inspects the Windows desktop layer and has nothing to do here");
}
