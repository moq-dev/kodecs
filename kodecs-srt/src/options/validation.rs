/// Options that check their own values.
pub(crate) trait Validation {
	type Error;

	fn is_valid(&self) -> Result<(), Self::Error>;
}
