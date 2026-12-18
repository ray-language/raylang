package main

import (
	"fmt"
	"os"
	"regexp"
	"strconv"
	"time"
)

func main() {
	t0 := time.Now()
	n := 200000
	pattern := regexp.MustCompile(`^user(\d+) GET /api/(\d+) (\d+) (\d+)ms$`)
	checksum := 0
	matchCount := 0
	buf := make([]byte, 0, 64)

	for i := 0; i < n; i++ {
		status := 200
		if i%5 == 4 {
			status = 404
		}
		buf = buf[:0]
		buf = append(buf, "user"...)
		buf = strconv.AppendInt(buf, int64(i), 10)
		buf = append(buf, " GET /api/"...)
		buf = strconv.AppendInt(buf, int64(i%50), 10)
		buf = append(buf, ' ')
		buf = strconv.AppendInt(buf, int64(status), 10)
		buf = append(buf, ' ')
		buf = strconv.AppendInt(buf, int64(i%250), 10)
		buf = append(buf, "ms"...)
		line := string(buf)

		m := pattern.FindStringSubmatch(line)
		if m != nil {
			matchCount++
			uid, _ := strconv.Atoi(m[1])
			path, _ := strconv.Atoi(m[2])
			st, _ := strconv.Atoi(m[3])
			ms, _ := strconv.Atoi(m[4])
			checksum = (checksum*31 + uid + path + st + ms) % 1000000007
		}
	}

	fmt.Println(matchCount)
	fmt.Println(checksum)
	fmt.Fprintf(os.Stderr, "bench_ns=%d\n", time.Since(t0).Nanoseconds())
}
