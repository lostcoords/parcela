// Exercise XNU table shapes that are difficult to observe on a live host.
#include "../../src/process/darwin.c"
#include <stdio.h>
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "Failed: %s\n", #x); return 1; } } while (0)

int main(void) {
    struct xinpgen gen = {.xig_len = sizeof(gen), .xig_gen = 4};
    uint8_t bytes[sizeof(gen) * 2 + sizeof(struct xtcpcb64)] = {0};
    struct parcela_tcp_entry out;
    memcpy(bytes, &gen, sizeof(gen));
    CHECK(parcela_tcp_records(bytes, sizeof(gen), 443, 0, &out, 1) == 0);
    gen.xig_count = 1;
    memcpy(bytes, &gen, sizeof(gen));
    CHECK(parcela_tcp_records(bytes, sizeof(gen), 443, 0, &out, 1) == -EPROTO);
    struct xtcpcb64 row = {.xt_len = sizeof(row), .t_state = TCPS_LISTEN};
    row.xt_inpcb.inp_lport = htons(443);
    memcpy(bytes + sizeof(gen), &row, sizeof(row));
    memcpy(bytes + sizeof(gen) + sizeof(row), &gen, sizeof(gen));
    CHECK(parcela_tcp_records(bytes, sizeof(bytes), 443, 0, &out, 1) == -EAGAIN);
    row.xt_inpcb.xi_socket.xso_len = sizeof(row.xt_inpcb.xi_socket);
    row.xt_inpcb.xi_socket.so_type = SOCK_STREAM;
    row.xt_inpcb.xi_socket.so_options = SO_ACCEPTCONN | SO_REUSEPORT;
    row.xt_inpcb.xi_socket.xso_protocol = IPPROTO_TCP;
    memcpy(bytes + sizeof(gen), &row, sizeof(row));
    CHECK(parcela_tcp_records(bytes, sizeof(bytes), 443, 0, &out, 1) == 1 && out.reuse == 1);
    gen.xig_gen += 1;
    memcpy(bytes + sizeof(gen) + sizeof(row), &gen, sizeof(gen));
    CHECK(parcela_tcp_records(bytes, sizeof(bytes), 443, 0, &out, 1) == -EAGAIN);
    puts("PASS Darwin empty, incomplete, transient and reusable TCP records");
    return 0;
}
