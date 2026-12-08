use std::path::Path;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--capabilities") {
        println!("data_v1 statistics_v1 engine_v1");
        return;
    }
    let result = match args.as_slice() {
        [mode, dir] if mode == "--engine" => quantstone_factor_engine::engine::run(Path::new(dir)),
        [mode, dir] if mode == "--statistics" => {
            quantstone_factor_engine::statistics::run(Path::new(dir))
        }
        [dir] => quantstone_factor_engine::prepare(Path::new(dir)),
        _ => Err("Expected job directory or --statistics directory".into()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
