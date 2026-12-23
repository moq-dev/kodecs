use super::SrtVersion;

#[test]
fn test_parse() {
	let version = |major, minor, patch| SrtVersion { major, minor, patch };
	assert_eq!(SrtVersion::parse(0x01_02_03), version(1, 2, 3));
	assert_eq!(SrtVersion::parse(0x00_00_00), version(0, 0, 0));
}
