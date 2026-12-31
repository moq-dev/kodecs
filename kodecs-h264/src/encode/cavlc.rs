//! CAVLC macroblock syntax backed by the proven native Rattle writer.
#![forbid(unsafe_code)]

use crate::api::{self, CavlcContext};
#[cfg(any(test, feature = "internals"))]
use crate::decode::cavlc::Block;
use crate::decode::macroblock::{Context, Mb};
use crate::decode::tables::{CBP_INTER, CBP_INTRA, COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC};
use crate::syntax::Error;
#[cfg(any(test, feature = "internals"))]
use crate::syntax::write::BitWriter;

/// Share the decoder tables, converting each (code, length) pair at compile time.
const fn pack<const R: usize, const C: usize>(src: [[(u8, u8); C]; R]) -> [[u16; C]; R] {
	let mut out = [[0; C]; R];
	let mut r = 0;
	while r < R {
		let mut c = 0;
		while c < C {
			let (code, len) = src[r][c];
			out[r][c] = u16::from_be_bytes([code, len]);
			c += 1;
		}
		r += 1;
	}
	out
}

const TOKENS: [[u16; 68]; 5] = pack(COEFF_TOKEN);
const ZEROS: [[u16; 16]; 16] = pack(TOTAL_ZEROS);
const ZEROS_DC: [[u16; 4]; 4] = pack(TOTAL_ZEROS_DC);
const RUNS: [[u16; 15]; 8] = pack(RUN_BEFORE);

fn tables() -> api::CavlcTables<'static> {
	api::cavlc_tables(&TOKENS, &ZEROS, &ZEROS_DC, &RUNS, &CBP_INTRA, &CBP_INTER).expect("fixed CAVLC table dimensions")
}

/// CAVLC codes `mb`'s own `mb_qp_delta`, and has no 8x8 transform.
fn view<'a>(ctx: &Context, mb: &'a Mb) -> api::CabacMb<'a> {
	let slice = super::cabac::Slice {
		refs: ctx.refs[0],
		qp: 0,
		high: false,
	};
	super::cabac::view_with(mb, slice)
}

fn context(ctx: &Context) -> CavlcContext {
	CavlcContext {
		p: ctx.p,
		b: ctx.b,
		refs: ctx.refs[0],
		left: ctx.left,
		top: ctx.top,
	}
}

#[cfg(any(test, feature = "internals"))]
pub fn residual_block(w: &mut BitWriter, nc: i32, kind: Block, coeff: &[i32; 16]) -> Result<u8, Error> {
	api::residual_block(w, tables(), nc, &coeff[..kind.max()])
}

#[cfg(test)]
pub fn write(w: &mut BitWriter, ctx: &Context, mb: &Mb) -> Result<(), Error> {
	api::write(w, tables(), &context(ctx), view(ctx, mb))
}

pub(super) fn push_row(row: &mut api::RowBits, ctx: &Context, mb: &Mb) -> Result<(), Error> {
	row.push(tables(), &context(ctx), view(ctx, mb))
}

#[cfg(test)]
mod test;
