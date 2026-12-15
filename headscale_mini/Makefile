# Keep the verified image and its evidence outside the flake.
OUT ?= ../reader-control-hardening/artifacts/asterinas
.PHONY: asterinas-image check-asterinas
asterinas-image:
	deploy/asterinas-image "$(OUT)"

check-asterinas:
	deploy/asterinas-image "$(OUT)" --cold

PUZZLE_OUT ?= ../reader-control-hardening/artifacts/puzzle
.PHONY: asterinas-puzzle
asterinas-puzzle:
	deploy/asterinas-puzzle "$(OUT)/image" "$(PUZZLE_OUT)"
