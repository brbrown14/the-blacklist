/*
 * bb-healthcheck: a container health probe for images without a shell.
 *
 *   bb-healthcheck <ipv4-address> <port> <path>
 *
 * Sends "GET <path> HTTP/1.0" and exits 0 when the status code is 2xx,
 * 1 otherwise. Built statically (gcc -static) in the Rust build stages and
 * copied into the api, cli and worker images, so that the distroless images
 * need neither curl nor a shell (docs/08-ops-legal-trust/security.md,
 * "Own images").
 */
#include <arpa/inet.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 4) {
        fprintf(stderr, "usage: %s <ipv4-address> <port> <path>\n", argv[0]);
        return 2;
    }
    const char *host = argv[1];
    long port = strtol(argv[2], NULL, 10);
    const char *path = argv[3];
    if (port <= 0 || port > 65535 || path[0] != '/' || strlen(path) > 200) {
        fprintf(stderr, "bad port or path\n");
        return 2;
    }

    struct sockaddr_in addr;
    memset(&addr, 0, sizeof addr);
    addr.sin_family = AF_INET;
    addr.sin_port = htons((unsigned short)port);
    if (inet_pton(AF_INET, host, &addr.sin_addr) != 1) {
        fprintf(stderr, "not an IPv4 address: %s\n", host);
        return 2;
    }

    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) {
        perror("socket");
        return 1;
    }
    struct timeval tv;
    tv.tv_sec = 3;
    tv.tv_usec = 0;
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);

    if (connect(fd, (struct sockaddr *)&addr, sizeof addr) != 0) {
        perror("connect");
        close(fd);
        return 1;
    }

    char req[320];
    int n = snprintf(req, sizeof req, "GET %s HTTP/1.0\r\nHost: %s\r\nConnection: close\r\n\r\n", path, host);
    if (n <= 0 || (size_t)n >= sizeof req) {
        close(fd);
        return 2;
    }
    ssize_t sent = 0;
    while (sent < n) {
        ssize_t w = write(fd, req + sent, (size_t)(n - sent));
        if (w <= 0) {
            perror("write");
            close(fd);
            return 1;
        }
        sent += w;
    }

    /* "HTTP/1.x NNN" is 12 bytes; read until we have them. */
    char buf[64];
    size_t got = 0;
    while (got < 12) {
        ssize_t r = read(fd, buf + got, sizeof buf - 1 - got);
        if (r <= 0) {
            break;
        }
        got += (size_t)r;
    }
    close(fd);
    buf[got] = '\0';
    if (got < 12 || strncmp(buf, "HTTP/1.", 7) != 0) {
        fprintf(stderr, "no HTTP status line\n");
        return 1;
    }
    if (buf[9] == '2') {
        return 0;
    }
    fprintf(stderr, "status %.3s\n", buf + 9);
    return 1;
}
