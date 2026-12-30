//! Write the fuzzer corpus to disk: `fuzz-seeds <dir>` fills `<dir>/<target>/` with one file
//! per seed.
//!
//! `just fuzz` runs this before each session, so the corpus always matches the scripts in
//! `kodecs_nvenc::fuzz` rather than whatever was written last.

fn main() {
	let root = std::env::args().nth(1).expect("usage: fuzz-seeds <dir>");
	let root = std::path::Path::new(&root);

	let mut written = 0;
	for target in kodecs_nvenc::fuzz::TARGETS {
		let dir = root.join(target.name);
		std::fs::create_dir_all(&dir).expect("could not create the seed directory");
		for (name, data) in target.seeds {
			std::fs::write(dir.join(name), data).expect("could not write a seed");
			written += 1;
		}
	}
	println!("wrote {written} seeds to {}", root.display());
}
