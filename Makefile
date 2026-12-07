.DEFAULT_GOAL := build

# Keep separate release targets sequential when requested together.
ifeq ($(MAKELEVEL),0)
.NOTPARALLEL:
endif

# Keep recursive builds behind the release wrapper, including in dry runs.
submake = $(MAKE) --no-print-directory

.PHONY: build-win build-linux build all release

build-win:
	@./packaging/release.sh ./packaging/windows/build.sh

build-linux:
	@./packaging/release.sh ./packaging/linux/package.sh

build:
	@./packaging/release.sh $(submake) -j2 build-linux build-win

all:
	@./packaging/release.sh ./packaging/publish.sh $(submake) build

release:
	@./packaging/github-release.sh $(submake) build
