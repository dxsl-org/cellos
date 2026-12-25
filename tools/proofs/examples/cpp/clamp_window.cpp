#include <cstdint>
#include <cassert>

// Verifiable C++17 Subset compliant with ADR-0034 (`extern "C" ... noexcept`, no float FFI)
extern "C" uint32_t clamp_window_cpp(uint32_t requested, uint32_t limit) noexcept {
    uint32_t capped = (requested > limit) ? limit : requested;
    assert(capped <= limit);
    assert(capped <= requested);
    return capped;
}
