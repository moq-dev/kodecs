# [M] Run VA-API hardware tests on each render node

## Goal

Run the ignored kodecs-vaapi tests on each Intel or AMD render node and fail
on a missing encoder, decoder, VPP entry point, or FFmpeg tool.

## Plan

The hardware tests open the first suitable device. Select each node in turn
so all fixtures, encoders and decoders exercise that GPU. Run the selection
on the GPU runner once an Intel or AMD render node is available.
