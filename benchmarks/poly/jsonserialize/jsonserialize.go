package main

import (
	"fmt"
	"os"
	"strconv"
	"strings"
	"time"
)

func main() {
	t0 := time.Now()
	parts := make([]string, 0, 400000)
	buf := make([]byte, 0, 64)
	for i := 0; i < 400000; i++ {
		buf = buf[:0]
		buf = append(buf, `{"id":`...)
		buf = strconv.AppendInt(buf, int64(i), 10)
		buf = append(buf, `,"name":"user`...)
		buf = strconv.AppendInt(buf, int64(i), 10)
		buf = append(buf, `","score":`...)
		buf = strconv.AppendInt(buf, int64(i%100), 10)
		buf = append(buf, '}')
		parts = append(parts, string(buf))
	}
	out := strings.Join(parts, "\n")
	fmt.Println(len(out))
	fmt.Println(len(parts))
	fmt.Fprintf(os.Stderr, "bench_ns=%d\n", time.Since(t0).Nanoseconds())
}
