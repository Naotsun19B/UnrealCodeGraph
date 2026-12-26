#pragma once

#include "rust/cxx.h"

// Compare PE imports with a trusted provider without loading either image.
rust::String checkImports(
	rust::Slice<const uint8_t> consumer,
	rust::Slice<const uint8_t> provider,
	rust::Str module
);

// Return owned JSON for one translation unit. All borrowed arguments expire on return.
rust::String analyze(
	rust::Str path,
	rust::Str source,
	rust::Slice<const rust::String> arguments,
	rust::Str focus
);
