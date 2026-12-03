# Migrating from moq-vaapi

Depend on `kodecs-vaapi = "0.1"` and change imports to `kodecs_vaapi`.
Construct `encode::Config` with named fields. To preserve the former
constructor defaults, set `codec: Codec::H264`, `device: None`, and
`color: Color::infer(height)`.
