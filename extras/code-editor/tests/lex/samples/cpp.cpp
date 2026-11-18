#pragma once
#include <vector>

namespace geom {

template <typename T>
class Vec final {
public:
    [[nodiscard]] constexpr T dot(const Vec& o) const noexcept { return x * o.x; }
    T x{};
};

}  // namespace geom

auto main() -> int {
    std::vector<int> v{1'000, 2, 3};
    auto raw = R"delim(raw ")" text)delim";
    auto s = u8"utf8";
    for (auto& i : v) { i *= 2; }
    geom::Vec<float> p;
    return static_cast<int>(p.dot(p)) + nullptr == nullptr;
}
