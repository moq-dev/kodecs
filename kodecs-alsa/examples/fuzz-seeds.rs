//! Write the fuzzer corpus to disk: `fuzz-seeds <dir>` fills
//! `<dir>/<target>/` with one file per seed.
//!
//! `just fuzz` runs this before each session, so the corpus always matches the
//! seeds in `kodecs_alsa::fuzz` rather than whatever was written last.

#[cfg(target_os = "linux")]
fn main() {
	let root = std::env::args().nth(1).expect("usage: fuzz-seeds <dir>");
	let root = std::path::Path::new(&root);

	for (target, _) in kodecs_alsa::fuzz::TARGETS {
		let dir = root.join(target);
		std::fs::create_dir_all(&dir).expect("could not create the seed directory");
	}

	let seeds = kodecs_alsa::fuzz::SEEDS;
	for (name, data) in seeds {
		std::fs::write(root.join("alsa_pcm").join(name), data).expect("could not write a seed");
	}

	println!("wrote {} seeds to {}", seeds.len(), root.display());
}

// The crate is empty off Linux, so there is nothing to seed, but `--all-features` still builds this.
#[cfg(not(target_os = "linux"))]
fn main() {}
