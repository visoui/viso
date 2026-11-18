package main

import (
	"fmt"
	"strings"
)

// Point is a point.
type Point struct {
	X, Y int
}

func (p *Point) String() string {
	return fmt.Sprintf("(%d, %d)", p.X, p.Y)
}

func main() {
	raw := `raw
multi-line`
	r := 'x'
	var n uint64 = 0xff
	ch := make(chan int, 10)
	go func() { ch <- 1 }()
	fmt.Println(strings.ToUpper(raw), r, n, nil, true)
}
