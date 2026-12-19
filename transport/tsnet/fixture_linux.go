//go:build synthetic && rustedge

package main

/*
#cgo LDFLAGS: ${SRCDIR}/../../target/tsnet/rust/debug/libparcela_tsnet_fixture.a -ldl -lm
extern int ParcelaSyntheticEdge(const void *data, int len);
*/
import "C"

import "unsafe"

func syntheticEdge(data []byte) bool {
	return C.ParcelaSyntheticEdge(unsafe.Pointer(unsafe.SliceData(data)), C.int(len(data))) == 0
}
