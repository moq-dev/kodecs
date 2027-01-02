#!/usr/bin/env bash
# Validate and summarize the schema-v6 reports emitted by `swole bench --report`.
# The Nightly job passes no arguments and reads same-run artifacts from RUNNER_TEMP.
# Tests pass report paths explicitly so every fixture exercises this exact reader.
set -euo pipefail

: "${BENCH_BASE:=}"
: "${MATRIX:=}"

if [[ -n ${1:-} ]]; then
	reports=("$@")
else
	: "${RUNNER_TEMP:?RUNNER_TEMP is required when no report paths are given}"
	shopt -s nullglob
	reports=("$RUNNER_TEMP"/reports/*/bench.json)
fi

if [[ -z $MATRIX ]]; then
	echo 'bench-report: MATRIX is required' >&2
	exit 1
fi

output=$(jq -nr --arg base "$BENCH_BASE" --argjson matrix "$MATRIX" --argjson files "${#reports[@]}" '
	def finite_number:
		type == "number" and isfinite and (isnan | not);
	def valid_timing:
		.time.unit == "ns" and (.time.value | finite_number and . >= 0);
	def valid_bounds:
		type == "object"
		and .unit == "head/base"
		and (.value | finite_number)
		and (.lower | finite_number)
		and (.upper | finite_number)
		and (0 < .lower and .lower <= .value and .value <= .upper);
	# timer_changed normally has no ratio fields. If a producer supplies them, accept
	# only a complete, well-formed diagnostic interval with the same unit.
	def valid_optional_bounds:
		[.value?, .lower?, .upper?] as $bounds
		| if all($bounds[]; . == null) then
				((has("unit") | not) or .unit == "head/base")
			else valid_bounds
			end;
	def valid_overhead:
		. == null or ((. | finite_number) and . >= 0);
	def row_error($key; $message):
		error("invalid change for \($key): \($message)");
	def change_line($key; $row; $overhead):
		$row.value.change as $change
		| if ($change | type) != "object" then row_error($key; "missing change object")
		elif (($change | has("verdict")) | not) or ($change.verdict | type) != "string" then
			row_error($key; "missing or malformed verdict")
		else $change.verdict as $verdict
		| if ($verdict != "unresolved") and ($change | has("reason")) then
				row_error($key; "unexpected reason for \($verdict)")
			elif $verdict == "unchanged" then
				if ($change | valid_bounds | not) then row_error($key; "invalid unchanged bounds") else empty end
			elif $verdict == "inconclusive" then
				if ($change | valid_bounds | not) then row_error($key; "invalid inconclusive bounds")
				else "- `\($key)` · inconclusive · \($change.value)× [\($change.lower), \($change.upper)]"
				end
			elif ($verdict | IN("slower", "faster")) then
				if ($change | valid_bounds | not) then row_error($key; "invalid directional bounds")
				else "- `\($key)` · \($verdict) · \($change.value)× [\($change.lower), \($change.upper)]"
				end
			elif $verdict == "unresolved" then
				if (($change | has("reason")) | not) or ($change.reason | type) != "string" then
					row_error($key; "missing or malformed unresolved reason")
				else $change.reason as $reason
				| if $reason == "timer_changed" then
					if ($change | valid_optional_bounds | not) then row_error($key; "invalid timer_changed bounds")
					else "- `\($key)` · unresolved · timer changed"
					end
				elif $reason == "mixed_window" then
					[$row.value.windows.base.window, $row.value.windows.head.window] as $windows
					| if ($change | valid_bounds | not) or (($windows | sort) != ["call", "sample"]) then
						row_error($key; "invalid mixed_window diagnostics")
					else "- `\($key)` · unresolved · mixed timing windows (\($windows | join(" → ")))"
					end
				elif $reason == "short_per_call_window" then
					[$row.value.windows.base.window, $row.value.windows.head.window] as $windows
					| if ($change | valid_bounds | not) or $windows != ["call", "call"] then
						row_error($key; "invalid short_per_call_window diagnostics")
					elif $overhead == null then
						"- `\($key)` · unresolved · per-call timing too close to clock resolution (clock overhead unavailable)"
					else
						"- `\($key)` · unresolved · per-call timing too close to clock resolution (clock overhead \($overhead) ns)"
					end
				elif $reason == "throughput_changed" then
					if ($change | valid_bounds | not) then row_error($key; "invalid throughput_changed diagnostics")
					else "- `\($key)` · unresolved · throughput changed (\($change.value)× [\($change.lower), \($change.upper)])"
					end
				else row_error($key; "unknown unresolved reason \($reason)")
				end
				end
			else row_error($key; "unknown verdict \($verdict)")
			end
		end;

	[inputs | {path:input_filename, report:.}] as $docs
	| if $files == 0 or ($docs | length) != $files or ($docs | unique_by(.path) | length) != $files then
		error("expected one swole bench report per file")
	  else . end
	| ($docs | map(.report)) as $reports
	| if any($reports[];
			(.schema_version != 6)
			or (.mode != "bench")
			or ((.benchmarks | type) != "object")
			or ((.benchmarks | length) == 0)
			or (if $base == "" then has("base") else .base != $base end)
			or ((.clock_overhead_ns?) | valid_overhead | not)
		) then
		error("expected nonempty swole bench reports (schema 6) against the planned base")
		else .
		end
	| if (($matrix | type) != "object") or (($matrix.include | type) != "array") or (($matrix.include | length) == 0) then
		error("invalid benchmark matrix")
		else .
		end
	| ([$matrix.include[].benchmarks[]] | sort) as $listed
	| if ($listed | length) == 0 or any($listed[]; type != "string") or (($listed | length) != ($listed | unique | length)) then
		error("invalid benchmark matrix names")
		else .
		end
	| ([$reports[].benchmarks | keys[]] | sort) as $timed
	| ($listed - $timed) as $missing
	| ($timed - $listed) as $extra
	| if ($timed | length) != ($timed | unique | length) then error("a benchmark was timed twice")
	  elif ($extra | length) > 0 then error("timed unlisted benchmarks: \($extra)")
	  else .
	  end
	| [$reports[] as $report
		| $report.benchmarks | to_entries[]
		| (.value | has("base")) as $has_base
		| (.value | has("head")) as $has_head
		| if ($has_base or $has_head) | not then
			error("benchmark row \(.key) has neither base nor head")
		  elif $has_base and ($base == "" or (.value.base | valid_timing | not)) then
			error("benchmark row \(.key) has invalid base timing")
		  elif $has_head and (.value.head | valid_timing | not) then
			error("benchmark row \(.key) has invalid head timing")
		  elif $has_base and $has_head then change_line(.key; .; $report.clock_overhead_ns)
		  elif .value | has("change") then
			error("benchmark row \(.key) has a change without both sides")
		  else empty
		  end
		] as $changes
	| (if ($changes | length) > 0 then
			"Benchmark changes (head/base, 95% interval)", $changes[], ""
		else empty end),
		"Timed \($timed | length) of \($listed | length) benchmarks in \($reports | length) of \($matrix.include | length) shards.",
		(if ($missing | length) > 0 then "", "Not timed:", ($missing[] | "- `\(.)`") else empty end)
' "${reports[@]}" < /dev/null)

if [[ -n ${GITHUB_STEP_SUMMARY:-} ]]; then
	printf '%s\n' "$output" | tee -a "$GITHUB_STEP_SUMMARY"
else
	printf '%s\n' "$output"
fi
