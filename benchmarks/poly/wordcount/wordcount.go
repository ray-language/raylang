package main

import (
	"bytes"
	"fmt"
	"os"
	"slices"
	"strconv"
	"time"
)

func main() {
	t0 := time.Now()
	base := "the quick brown fox jumps over the lazy dog and runs away fast today"
	m := make(map[string]int)
	buf := make([]byte, 0, 128)
	for r := 0; r < 120000; r++ {
		buf = buf[:0]
		buf = strconv.AppendInt(buf, int64(r%1000), 10)
		buf = append(buf, ' ')
		buf = append(buf, base...)
		rest := buf
		for {
			i := bytes.IndexByte(rest, ' ')
			var w []byte
			if i < 0 {
				w = rest
			} else {
				w = rest[:i]
			}
			// m[string(w)]++ no aloca en el acierto (optimización del compilador de Go)
			m[string(w)]++
			if i < 0 {
				break
			}
			rest = rest[i+1:]
		}
	}
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	slices.Sort(keys)
	acc := 0
	for _, k := range keys {
		acc = (acc*31 + m[k]) % 1000000007
	}
	fmt.Println(len(m))
	fmt.Println(acc)
	fmt.Fprintf(os.Stderr, "bench_ns=%d\n", time.Since(t0).Nanoseconds())
}
