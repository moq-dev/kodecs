use super::*;

#[test]
fn formatting() {
	assert_eq!(
		format!("{:?}", Passphrase::try_from("1234567890".to_string()).unwrap()),
		"Passphrase"
	);
}

#[test]
fn try_from() {
	use OptionsError::*;
	assert_eq!(Passphrase::try_from("123456789".to_string()), Err(PassphraseLength(9)));
	assert_eq!(
		Passphrase::try_from(String::from_utf8_lossy(&[b'X'; 80]).to_string()),
		Err(PassphraseLength(80))
	);
}
