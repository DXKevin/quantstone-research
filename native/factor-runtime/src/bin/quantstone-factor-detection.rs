fn main() {
    let args: Vec<_> = std::env::args().collect();
    let result = if args.len() == 3 {
        quantstone_factor_runtime::detection::run(
            std::path::Path::new(&args[1]),
            std::path::Path::new(&args[2]),
        )
    } else {
        Err("需提供请求文件和任务目录".into())
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1)
    }
}
