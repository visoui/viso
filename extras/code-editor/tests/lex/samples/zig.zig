const std = @import("std");

/// Adds.
pub fn add(a: i32, b: i32) i32 {
    return a + b;
}

pub fn main() !void {
    const stdout = std.io.getStdOut().writer();
    var x: u8 = 'z';
    try stdout.print("{d}\n", .{add(1, 2)});
    x += 1;
}

test "add" {
    try std.testing.expect(add(1, 2) == 3);
}
