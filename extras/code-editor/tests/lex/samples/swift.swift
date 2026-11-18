import Foundation

/// A shape.
protocol Shape {
    var area: Double { get }
}

@MainActor
struct Circle: Shape {
    let radius: Double
    var area: Double { .pi * radius * radius }

    func describe() -> String {
        #if DEBUG
        let multi = """
        radius \(radius)
        """
        #endif
        return "circle of \(radius) and \("nested")"
    }
}

/* outer /* inner */ outer */
let shapes: [any Shape] = [Circle(radius: 2.0)]
