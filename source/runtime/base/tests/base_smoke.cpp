#include <bee/base/engine_name.h>

#include <expected>
#include <iostream>
#include <string_view>

int main()
{
    const std::expected<std::string_view, int> reported_name = bee::base::engine_name();
    const auto name = reported_name.value_or("<unavailable>");
    if (name == "Bee") {
        return 0;
    }

    std::cerr << "Expected engine name Bee, got " << name << '\n';
    return 1;
}
