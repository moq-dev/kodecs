use crate::bindings::VARectangle;
use crate::mock::{context, ProcPipeline, State};
use crate::{BufferType, ProcColorProperties, ProcPipelineParameterBuffer};

fn rectangle(x: i16) -> VARectangle {
	VARectangle {
		x,
		y: 2,
		width: 64,
		height: 48,
	}
}

fn parameters(filters: Option<Vec<u32>>, references: Option<Vec<u32>>) -> ProcPipelineParameterBuffer {
	ProcPipelineParameterBuffer::new(
		7,
		Some(rectangle(1)),
		0,
		Some(rectangle(3)),
		0,
		0,
		0,
		0,
		filters,
		references.clone(),
		references,
		0,
		0,
		Some(vec![9]),
		0,
		0,
		ProcColorProperties::default(),
		ProcColorProperties::default(),
		0,
	)
}

/// The driver reads what the parameters own through their pointers, however often the
/// wrapper moved between being built and being handed over.
#[test]
fn the_driver_reads_the_owned_parameters_after_moves() {
	let (context, _config, mock) = context(State::default());
	// Through a box and back out, so the wrapper and the regions it holds inline move.
	let moved = *Box::new(parameters(Some(vec![4, 5]), Some(vec![])));
	let mut moved = vec![moved];
	context
		.create_buffer(BufferType::ProcPipelineParameter(moved.remove(0)))
		.expect("create a pipeline buffer");
	context
		.create_buffer(BufferType::ProcPipelineParameter(parameters(None, None)))
		.expect("create a pipeline buffer");

	let expected = |filters, references: Option<Vec<u32>>| ProcPipeline {
		surface: 7,
		surface_region: Some(rectangle(1)),
		output_region: Some(rectangle(3)),
		filters,
		forward_references: references.clone(),
		backward_references: references,
		additional_outputs: Some(vec![9]),
	};
	assert_eq!(
		mock.state().pipelines,
		[expected(Some(vec![4, 5]), Some(vec![])), expected(None, None)]
	);
}
