#include <cstdint>
#include <stdexcept>

// Out-of-subset C++ module (uses try/catch/throw internal exception caught before noexcept ABI)
static uint32_t checked_scale_internal(uint32_t units, uint32_t factor) {
    if (units > 4096 || factor > 4096) {
        throw std::overflow_error("scale bound exceeded");
    }
    return units * factor;
}

extern "C" uint32_t safe_scale_ffi(uint32_t units, uint32_t factor) noexcept {
    try {
        return checked_scale_internal(units, factor);
    } catch (...) {
        return 0;
    }
}
