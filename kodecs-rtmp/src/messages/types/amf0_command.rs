use crate::amf0;
use crate::amf0::Amf0Value;
use crate::messages::MessageSerializationError;
use bytes::Bytes;

pub fn serialize(
	command_name: String,
	transaction_id: f64,
	command_object: Amf0Value,
	mut additional_arguments: Vec<Amf0Value>,
) -> Result<Bytes, MessageSerializationError> {
	let mut values = vec![
		Amf0Value::Utf8String(command_name),
		Amf0Value::Number(transaction_id),
		command_object,
	];

	values.append(&mut additional_arguments);
	let bytes = amf0::serialize(&values)?;

	Ok(Bytes::from(bytes))
}
