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
	statuses := []string{"200", "200", "200", "404", "500"}
	cnt := make(map[string]int)
	lat := make(map[string]int)
	buf := make([]byte, 0, 64)
	for i := 0; i < 150000; i++ {
		buf = buf[:0]
		buf = append(buf, "GET /api/"...)
		buf = strconv.AppendInt(buf, int64(i%50), 10)
		buf = append(buf, ' ')
		buf = append(buf, statuses[i%5]...)
		buf = append(buf, ' ')
		buf = strconv.AppendInt(buf, int64(i%250), 10)
		_, rest, _ := bytes.Cut(buf, []byte{' '})
		path, rest, _ := bytes.Cut(rest, []byte{' '})
		status, ms, _ := bytes.Cut(rest, []byte{' '})
		cnt[string(status)]++
		n := 0
		for _, c := range ms {
			n = n*10 + int(c-'0')
		}
		lat[string(path)] += n
	}
	keys := make([]string, 0, len(cnt))
	for k := range cnt {
		keys = append(keys, k)
	}
	slices.Sort(keys)
	for _, k := range keys {
		fmt.Println(k + " " + strconv.Itoa(cnt[k]))
	}
	total := 0
	for _, v := range lat {
		total += v
	}
	fmt.Println(total)
	fmt.Fprintf(os.Stderr, "bench_ns=%d\n", time.Since(t0).Nanoseconds())
}
