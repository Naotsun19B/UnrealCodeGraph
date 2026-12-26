#pragma once

#include "rust/cxx.h"

// Return owned JSON for one translation unit. All borrowed arguments expire on return.
rust::String analyze(
	rust::Str path,
	rust::Str source,
	rust::Slice<const rust::String> arguments,
	rust::Str focus
);
