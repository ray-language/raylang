package main

import (
	"bytes"
	"fmt"
	"os"
	"strconv"
	"time"
)

func atoi(b []byte) int {
	n := 0
	for _, c := range b {
		n = n*10 + int(c-'0')
	}
	return n
}

func main() {
	t0 := time.Now()
	n := 400000
	checksum := 0
	totalNameLen := 0
	buf := make([]byte, 0, 64)
	namePrefix := []byte(`"name":"`)
	for i := 0; i < n; i++ {
		buf = buf[:0]
		buf = append(buf, `{"id":`...)
		buf = strconv.AppendInt(buf, int64(i), 10)
		buf = append(buf, `,"name":"user`...)
		buf = strconv.AppendInt(buf, int64(i), 10)
		buf = append(buf, `","score":`...)
		buf = strconv.AppendInt(buf, int64(i%100), 10)
		buf = append(buf, '}')
		line := buf

		idStart := bytes.IndexByte(line, ':') + 1
		idEnd := bytes.IndexByte(line, ',')
		idVal := atoi(line[idStart:idEnd])

		nameStart := bytes.Index(line, namePrefix) + len(namePrefix)
		nameEnd := bytes.IndexByte(line[nameStart:], '"') + nameStart
		nameVal := line[nameStart:nameEnd]

		scoreStart := bytes.LastIndexByte(line, ':') + 1
		scoreEnd := bytes.LastIndexByte(line, '}')
		scoreVal := atoi(line[scoreStart:scoreEnd])

		checksum = (checksum*31 + idVal + scoreVal) % 1000000007
		totalNameLen += len(nameVal)
	}
	fmt.Println(checksum)
	fmt.Println(totalNameLen)
	fmt.Fprintf(os.Stderr, "bench_ns=%d\n", time.Since(t0).Nanoseconds())
}
