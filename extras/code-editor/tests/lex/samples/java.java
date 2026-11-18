package com.example;

import java.util.List;

/**
 * Javadoc.
 */
@FunctionalInterface
public interface Shape {
    double area();
}

public final class Circle implements Shape {
    private static final double PI = 3.14159d;
    private final double r;

    @Override
    public double area() {
        String text = """
            text block
            """;
        char c = '\'';
        return PI * r * r + 0x10L;
    }
}
