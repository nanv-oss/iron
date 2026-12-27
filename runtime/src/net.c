/* Portable TCP/UDP sockets and address resolution.
   Windows uses Winsock 2 (ws2_32); POSIX uses BSD sockets. */

#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
typedef int IronSockLen;
typedef SOCKET IronSocket;
#define IRON_INVALID_SOCKET INVALID_SOCKET
#define iron_closesocket closesocket
#else
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netdb.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <unistd.h>
typedef socklen_t IronSockLen;
typedef int IronSocket;
#define IRON_INVALID_SOCKET (-1)
#define iron_closesocket close
#endif

/* ABI-compatible with the compiler-generated `&[u8]` slice struct. */
typedef struct IronNetBytes {
    const uint8_t* data;
    size_t len;
} IronNetBytes;

typedef struct IronNetBase {
    IronSocket fd;
    int closed;
} IronNetBase;

typedef struct IronNetListener {
    IronSocket fd;
    int closed;
} IronNetListener;

typedef struct IronNetStream {
    IronSocket fd;
    int closed;
} IronNetStream;

typedef struct IronNetUdp {
    IronSocket fd;
    int closed;
    int family;
} IronNetUdp;

#if defined(_WIN32)
static INIT_ONCE g_wsa_once = INIT_ONCE_STATIC_INIT;

static BOOL CALLBACK iron_wsa_init(PINIT_ONCE once, PVOID param, PVOID* context) {
    WSADATA data;
    (void)once;
    (void)param;
    (void)context;
    return WSAStartup(MAKEWORD(2, 2), &data) == 0;
}

static int net_global_init(void) {
    InitOnceExecuteOnce(&g_wsa_once, iron_wsa_init, NULL, NULL);
    return 1;
}
#else
static int net_global_init(void) {
    return 1;
}
#endif

static int net_last_error(void) {
#if defined(_WIN32)
    return WSAGetLastError();
#else
    return errno;
#endif
}

static int net_error_is_interrupted(int code) {
#if defined(_WIN32)
    return code == WSAEINTR;
#else
    return code == EINTR;
#endif
}

static int net_error_is_in_progress(int code) {
#if defined(_WIN32)
    return code == WSAEWOULDBLOCK || code == WSAEINPROGRESS ||
           code == WSAEINVAL || code == WSAEALREADY;
#else
    return code == EINPROGRESS || code == EWOULDBLOCK || code == EAGAIN;
#endif
}

static int net_error_is_would_block(int code) {
#if defined(_WIN32)
    return code == WSAEWOULDBLOCK || code == WSAETIMEDOUT;
#else
    return code == EWOULDBLOCK || code == EAGAIN || code == ETIMEDOUT;
#endif
}

static void net_set_msg(IronString* err, const char* message) {
    if (err != NULL) {
        iron_string_append_cstr(err, message);
    }
}

static void net_set_err(IronString* err, const char* what) {
    if (err == NULL) {
        return;
    }
    char buf[256];
    int code = net_last_error();
    snprintf(buf, sizeof(buf), "%s (error %d)", what, code);
    iron_string_append_cstr(err, buf);
}

static void net_set_code_err(IronString* err, const char* what, int code) {
    if (err == NULL) {
        return;
    }
    char buf[256];
    snprintf(buf, sizeof(buf), "%s (error %d)", what, code);
    iron_string_append_cstr(err, buf);
}

static int split_addr(IronStr addr, char* host, size_t host_cap, char* port, size_t port_cap) {
    if (addr.len == 0 || addr.data == NULL) {
        return 0;
    }
    const char* s = addr.data;
    size_t n = addr.len;
    size_t host_start = 0;
    size_t host_end = 0;
    size_t port_start = 0;
    size_t port_end = n;
    if (s[0] == '[') {
        size_t close = 1;
        while (close < n && s[close] != ']') {
            close++;
        }
        if (close >= n || close + 1 >= n || s[close + 1] != ':') {
            return 0;
        }
        host_start = 1;
        host_end = close;
        port_start = close + 2;
    } else {
        int64_t colon = -1;
        for (size_t i = 0; i < n; i++) {
            if (s[i] == ':') {
                colon = (int64_t)i;
            }
        }
        if (colon < 0) {
            return 0;
        }
        host_end = (size_t)colon;
        port_start = (size_t)colon + 1;
    }
    if (port_start >= port_end) {
        return 0;
    }
    size_t host_len = host_end - host_start;
    size_t port_len = port_end - port_start;
    if (host_len >= host_cap || port_len >= port_cap) {
        return 0;
    }
    if (host_len > 0) {
        memcpy(host, s + host_start, host_len);
    }
    host[host_len] = '\0';
    memcpy(port, s + port_start, port_len);
    port[port_len] = '\0';
    return 1;
}

static int format_sockaddr(const struct sockaddr* sa, IronSockLen salen, IronString* out) {
    char host[256];
    char serv[32];
    host[0] = '\0';
    serv[0] = '\0';
    if (getnameinfo(sa, salen, host, (IronSockLen)sizeof(host), serv,
                    (IronSockLen)sizeof(serv), NI_NUMERICHOST | NI_NUMERICSERV) != 0) {
        return 0;
    }
    if (sa->sa_family == AF_INET6) {
        iron_string_append_cstr(out, "[");
        iron_string_append_cstr(out, host);
        iron_string_append_cstr(out, "]:");
        iron_string_append_cstr(out, serv);
    } else {
        iron_string_append_cstr(out, host);
        iron_string_append_cstr(out, ":");
        iron_string_append_cstr(out, serv);
    }
    return 1;
}

static int set_nonblocking_raw(IronSocket fd, int enabled) {
#if defined(_WIN32)
    u_long mode = enabled ? 1UL : 0UL;
    return ioctlsocket(fd, FIONBIO, &mode) == 0 ? 0 : -1;
#else
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) {
        return -1;
    }
    if (enabled) {
        flags |= O_NONBLOCK;
    } else {
        flags &= ~O_NONBLOCK;
    }
    return fcntl(fd, F_SETFL, flags) == 0 ? 0 : -1;
#endif
}

static int connect_with_timeout(IronSocket fd, const struct sockaddr* sa, IronSockLen salen,
                                uint64_t timeout_ms, IronString* err) {
    if (timeout_ms == 0) {
        int rc;
        do {
            rc = connect(fd, sa, salen);
        } while (rc != 0 && net_error_is_interrupted(net_last_error()));
        if (rc == 0) {
            return 0;
        }
        net_set_err(err, "could not connect");
        return -1;
    }
    if (set_nonblocking_raw(fd, 1) != 0) {
        net_set_err(err, "could not set socket nonblocking");
        return -1;
    }
    int rc = connect(fd, sa, salen);
    if (rc != 0) {
        int code = net_last_error();
        if (!net_error_is_in_progress(code)) {
            set_nonblocking_raw(fd, 0);
            net_set_code_err(err, "could not connect", code);
            return -1;
        }
        fd_set writable;
        FD_ZERO(&writable);
        FD_SET(fd, &writable);
        struct timeval tv;
        tv.tv_sec = (long)(timeout_ms / 1000);
        tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
#if defined(_WIN32)
        int nfds = 0;
#else
        int nfds = (int)fd + 1;
#endif
        int selected = select(nfds, NULL, &writable, NULL, &tv);
        if (selected == 0) {
            set_nonblocking_raw(fd, 0);
            net_set_msg(err, "connection timed out");
            return -1;
        }
        if (selected < 0) {
            int code = net_last_error();
            set_nonblocking_raw(fd, 0);
            net_set_code_err(err, "could not connect", code);
            return -1;
        }
        int so_error = 0;
        IronSockLen len = (IronSockLen)sizeof(so_error);
        if (getsockopt(fd, SOL_SOCKET, SO_ERROR, (char*)&so_error, &len) != 0) {
            int code = net_last_error();
            set_nonblocking_raw(fd, 0);
            net_set_code_err(err, "could not inspect connection", code);
            return -1;
        }
        if (so_error != 0) {
            set_nonblocking_raw(fd, 0);
            net_set_code_err(err, "could not connect", so_error);
            return -1;
        }
    }
    set_nonblocking_raw(fd, 0);
    return 0;
}

static IronSocket bind_socket(const char* host, const char* port, int socktype,
                              int* out_family, IronString* err) {
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = socktype;
    if (host == NULL || host[0] == '\0') {
        hints.ai_flags = AI_PASSIVE;
    }
    struct addrinfo* result = NULL;
    const char* node = (host == NULL || host[0] == '\0') ? NULL : host;
    int rc = getaddrinfo(node, port, &hints, &result);
    if (rc != 0 || result == NULL) {
        net_set_msg(err, "could not resolve bind address");
        if (result != NULL) {
            freeaddrinfo(result);
        }
        return IRON_INVALID_SOCKET;
    }
    IronSocket fd = IRON_INVALID_SOCKET;
    for (struct addrinfo* ai = result; ai != NULL; ai = ai->ai_next) {
        IronSocket candidate = socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (candidate == IRON_INVALID_SOCKET) {
            continue;
        }
        if (bind(candidate, ai->ai_addr, (IronSockLen)ai->ai_addrlen) == 0) {
            fd = candidate;
            if (out_family != NULL) {
                *out_family = ai->ai_family;
            }
            break;
        }
        iron_closesocket(candidate);
    }
    if (fd == IRON_INVALID_SOCKET) {
        net_set_err(err, "could not bind socket");
    }
    freeaddrinfo(result);
    return fd;
}

static IronSocket connect_socket(IronStr addr, uint64_t timeout_ms, IronString* err) {
    char host[256];
    char port[32];
    if (!split_addr(addr, host, sizeof(host), port, sizeof(port))) {
        net_set_msg(err, "expected address in `host:port` form");
        return IRON_INVALID_SOCKET;
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo* result = NULL;
    const char* node = host[0] == '\0' ? NULL : host;
    if (getaddrinfo(node, port, &hints, &result) != 0 || result == NULL) {
        net_set_msg(err, "could not resolve address");
        if (result != NULL) {
            freeaddrinfo(result);
        }
        return IRON_INVALID_SOCKET;
    }
    IronSocket fd = IRON_INVALID_SOCKET;
    for (struct addrinfo* ai = result; ai != NULL; ai = ai->ai_next) {
        IronSocket candidate = socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (candidate == IRON_INVALID_SOCKET) {
            continue;
        }
        if (err != NULL) {
            iron_string_clear(err);
        }
        if (connect_with_timeout(candidate, ai->ai_addr, (IronSockLen)ai->ai_addrlen,
                                 timeout_ms, err) == 0) {
            fd = candidate;
            break;
        }
        iron_closesocket(candidate);
    }
    if (fd == IRON_INVALID_SOCKET && (err == NULL || err->len == 0)) {
        net_set_msg(err, "could not connect");
    }
    freeaddrinfo(result);
    return fd;
}

void* iron_net_tcp_listen(IronStr addr, IronString* err) {
    net_global_init();
    char host[256];
    char port[32];
    if (!split_addr(addr, host, sizeof(host), port, sizeof(port))) {
        net_set_msg(err, "expected address in `host:port` form");
        return NULL;
    }
    IronSocket fd = bind_socket(host, port, SOCK_STREAM, NULL, err);
    if (fd == IRON_INVALID_SOCKET) {
        return NULL;
    }
    if (listen(fd, 128) != 0) {
        net_set_err(err, "could not listen on socket");
        iron_closesocket(fd);
        return NULL;
    }
    IronNetListener* handle = (IronNetListener*)iron_alloc(sizeof(IronNetListener));
    handle->fd = fd;
    handle->closed = 0;
    return (void*)handle;
}

void* iron_net_tcp_connect(IronStr addr, uint64_t timeout_ms, IronString* err) {
    net_global_init();
    IronSocket fd = connect_socket(addr, timeout_ms, err);
    if (fd == IRON_INVALID_SOCKET) {
        return NULL;
    }
    IronNetStream* handle = (IronNetStream*)iron_alloc(sizeof(IronNetStream));
    handle->fd = fd;
    handle->closed = 0;
    return (void*)handle;
}

void* iron_net_tcp_accept(void* ptr, uint64_t timeout_ms, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "listener is closed");
        return NULL;
    }
    IronNetListener* listener = (IronNetListener*)ptr;
    if (listener->closed) {
        net_set_msg(err, "listener is closed");
        return NULL;
    }
    if (timeout_ms > 0) {
        fd_set readable;
        FD_ZERO(&readable);
        FD_SET(listener->fd, &readable);
        struct timeval tv;
        tv.tv_sec = (long)(timeout_ms / 1000);
        tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
#if defined(_WIN32)
        int nfds = 0;
#else
        int nfds = (int)listener->fd + 1;
#endif
        int selected = select(nfds, &readable, NULL, NULL, &tv);
        if (selected == 0) {
            net_set_msg(err, "accept timed out");
            return NULL;
        }
        if (selected < 0) {
            net_set_err(err, "could not wait for connection");
            return NULL;
        }
    }
    struct sockaddr_storage peer;
    IronSockLen peer_len = (IronSockLen)sizeof(peer);
    IronSocket client;
    do {
        client = accept(listener->fd, (struct sockaddr*)&peer, &peer_len);
    } while (client == IRON_INVALID_SOCKET && net_error_is_interrupted(net_last_error()));
    if (client == IRON_INVALID_SOCKET) {
        net_set_err(err, "could not accept connection");
        return NULL;
    }
    IronNetStream* stream = (IronNetStream*)iron_alloc(sizeof(IronNetStream));
    stream->fd = client;
    stream->closed = 0;
    return (void*)stream;
}

void iron_net_close(void* ptr) {
    if (ptr == NULL) {
        return;
    }
    IronNetBase* base = (IronNetBase*)ptr;
    if (!base->closed) {
        iron_closesocket(base->fd);
        base->closed = 1;
    }
    iron_free(ptr);
}

int iron_net_local_addr(void* ptr, IronString* out) {
    if (ptr == NULL) {
        return 0;
    }
    IronNetBase* base = (IronNetBase*)ptr;
    struct sockaddr_storage addr;
    IronSockLen len = (IronSockLen)sizeof(addr);
    if (getsockname(base->fd, (struct sockaddr*)&addr, &len) != 0) {
        return 0;
    }
    return format_sockaddr((const struct sockaddr*)&addr, len, out);
}

int iron_net_peer_addr(void* ptr, IronString* out) {
    if (ptr == NULL) {
        return 0;
    }
    IronNetBase* base = (IronNetBase*)ptr;
    struct sockaddr_storage addr;
    IronSockLen len = (IronSockLen)sizeof(addr);
    if (getpeername(base->fd, (struct sockaddr*)&addr, &len) != 0) {
        return 0;
    }
    return format_sockaddr((const struct sockaddr*)&addr, len, out);
}

int64_t iron_net_stream_read_some(void* ptr, size_t max, IronString* out, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "stream is closed");
        return -1;
    }
    IronNetStream* stream = (IronNetStream*)ptr;
    if (max == 0) {
        return 0;
    }
    if (max > (16u * 1024u * 1024u)) {
        max = 16u * 1024u * 1024u;
    }
    uint8_t* buf = (uint8_t*)malloc(max);
    if (buf == NULL) {
        net_set_msg(err, "out of memory reading stream");
        return -1;
    }
    int64_t got = 0;
    for (;;) {
        int rc = recv(stream->fd, (char*)buf, (int)max, 0);
        if (rc > 0) {
            got = (int64_t)rc;
            break;
        }
        if (rc == 0) {
            got = 0;
            break;
        }
        int code = net_last_error();
        if (net_error_is_interrupted(code)) {
            continue;
        }
        net_set_err(err, "could not read from socket");
        free(buf);
        return -1;
    }
    if (got > 0) {
        iron_string_append_str(out, iron_str((const char*)buf, (size_t)got));
    }
    free(buf);
    return got;
}

int iron_net_stream_read_to_end(void* ptr, IronString* out, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "stream is closed");
        return 0;
    }
    IronNetStream* stream = (IronNetStream*)ptr;
    char buf[8192];
    for (;;) {
        int rc = recv(stream->fd, buf, (int)sizeof(buf), 0);
        if (rc > 0) {
            iron_string_append_str(out, iron_str(buf, (size_t)rc));
            continue;
        }
        if (rc == 0) {
            return 1;
        }
        int code = net_last_error();
        if (net_error_is_interrupted(code)) {
            continue;
        }
        net_set_err(err, "could not read from socket");
        return 0;
    }
}

int64_t iron_net_stream_read_line(void* ptr, IronString* out, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "stream is closed");
        return -1;
    }
    IronNetStream* stream = (IronNetStream*)ptr;
    for (;;) {
        char c = 0;
        int rc = recv(stream->fd, &c, 1, 0);
        if (rc == 0) {
            if (out->len == 0) {
                return 0;
            }
            if (out->data[out->len - 1] == '\r') {
                out->len -= 1;
                out->data[out->len] = '\0';
            }
            return 1;
        }
        if (rc < 0) {
            int code = net_last_error();
            if (net_error_is_interrupted(code)) {
                continue;
            }
            net_set_err(err, "could not read from socket");
            return -1;
        }
        if (c == '\n') {
            if (out->len > 0 && out->data[out->len - 1] == '\r') {
                out->len -= 1;
                out->data[out->len] = '\0';
            }
            return 1;
        }
        if (out->len >= (4u * 1024u * 1024u)) {
            net_set_msg(err, "line is too long");
            return -1;
        }
        iron_string_append_str(out, iron_str(&c, 1));
    }
}

int iron_net_stream_write(void* ptr, IronNetBytes data, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "stream is closed");
        return 0;
    }
    IronNetStream* stream = (IronNetStream*)ptr;
    size_t offset = 0;
    while (offset < data.len) {
        size_t remaining = data.len - offset;
        if (remaining > (1u << 20)) {
            remaining = (1u << 20);
        }
        int flags = 0;
#if defined(MSG_NOSIGNAL)
        flags = MSG_NOSIGNAL;
#endif
        int sent = send(stream->fd, (const char*)(data.data + offset), (int)remaining, flags);
        if (sent > 0) {
            offset += (size_t)sent;
            continue;
        }
        if (sent == 0) {
            net_set_msg(err, "connection closed while writing");
            return 0;
        }
        int code = net_last_error();
        if (net_error_is_interrupted(code)) {
            continue;
        }
        net_set_err(err, "could not write to socket");
        return 0;
    }
    return 1;
}

int iron_net_stream_shutdown(void* ptr, int32_t how, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "stream is closed");
        return 0;
    }
    IronNetStream* stream = (IronNetStream*)ptr;
#if defined(_WIN32)
    int mode = SD_BOTH;
    if (how == 0) {
        mode = SD_RECEIVE;
    } else if (how == 1) {
        mode = SD_SEND;
    }
#else
    int mode = SHUT_RDWR;
    if (how == 0) {
        mode = SHUT_RD;
    } else if (how == 1) {
        mode = SHUT_WR;
    }
#endif
    if (shutdown(stream->fd, mode) != 0) {
        int code = net_last_error();
        if (!net_error_is_interrupted(code)) {
            net_set_err(err, "could not shut down socket");
            return 0;
        }
    }
    return 1;
}

int iron_net_set_timeout(void* ptr, uint64_t timeout_ms, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return 0;
    }
    IronNetBase* base = (IronNetBase*)ptr;
#if defined(_WIN32)
    DWORD tv = (DWORD)timeout_ms;
    const char* opt = (const char*)&tv;
    int opt_len = (int)sizeof(tv);
#else
    struct timeval tv;
    tv.tv_sec = (time_t)(timeout_ms / 1000);
    tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
    const char* opt = (const char*)&tv;
    IronSockLen opt_len = (IronSockLen)sizeof(tv);
#endif
    if (setsockopt(base->fd, SOL_SOCKET, SO_RCVTIMEO, opt, opt_len) != 0 ||
        setsockopt(base->fd, SOL_SOCKET, SO_SNDTIMEO, opt, opt_len) != 0) {
        net_set_err(err, "could not set socket timeout");
        return 0;
    }
    return 1;
}

int iron_net_set_nodelay(void* ptr, bool enabled, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return 0;
    }
    IronNetBase* base = (IronNetBase*)ptr;
    int value = enabled ? 1 : 0;
    if (setsockopt(base->fd, IPPROTO_TCP, TCP_NODELAY, (const char*)&value, (IronSockLen)sizeof(value)) != 0) {
        net_set_err(err, "could not set TCP_NODELAY");
        return 0;
    }
    return 1;
}

int iron_net_set_nonblocking(void* ptr, bool enabled, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return 0;
    }
    IronNetBase* base = (IronNetBase*)ptr;
    if (set_nonblocking_raw(base->fd, enabled ? 1 : 0) != 0) {
        net_set_err(err, "could not change blocking mode");
        return 0;
    }
    return 1;
}

int iron_net_resolve(IronStr host, int32_t port, IronString* out, IronString* err) {
    net_global_init();
    if (host.len == 0 || host.data == NULL) {
        net_set_msg(err, "host is empty");
        return 0;
    }
    char host_buf[256];
    if (host.len >= sizeof(host_buf)) {
        net_set_msg(err, "host name is too long");
        return 0;
    }
    memcpy(host_buf, host.data, host.len);
    host_buf[host.len] = '\0';
    char port_buf[32];
    snprintf(port_buf, sizeof(port_buf), "%d", (int)port);
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo* result = NULL;
    if (getaddrinfo(host_buf, port_buf, &hints, &result) != 0 || result == NULL) {
        net_set_msg(err, "could not resolve host");
        if (result != NULL) {
            freeaddrinfo(result);
        }
        return 0;
    }
    int found = 0;
    for (struct addrinfo* ai = result; ai != NULL; ai = ai->ai_next) {
        char hbuf[256];
        char sbuf[32];
        if (getnameinfo(ai->ai_addr, (IronSockLen)ai->ai_addrlen, hbuf,
                        (IronSockLen)sizeof(hbuf), sbuf, (IronSockLen)sizeof(sbuf),
                        NI_NUMERICHOST | NI_NUMERICSERV) != 0) {
            continue;
        }
        if (ai->ai_family == AF_INET6) {
            iron_string_append_cstr(out, "[");
            iron_string_append_cstr(out, hbuf);
            iron_string_append_cstr(out, "]:");
            iron_string_append_cstr(out, sbuf);
        } else {
            iron_string_append_cstr(out, hbuf);
            iron_string_append_cstr(out, ":");
            iron_string_append_cstr(out, sbuf);
        }
        iron_string_append_cstr(out, "\n");
        found = 1;
    }
    freeaddrinfo(result);
    if (!found) {
        net_set_msg(err, "could not format resolved address");
        return 0;
    }
    return 1;
}

void* iron_net_udp_bind(IronStr addr, IronString* err) {
    net_global_init();
    char host[256];
    char port[32];
    if (!split_addr(addr, host, sizeof(host), port, sizeof(port))) {
        net_set_msg(err, "expected address in `host:port` form");
        return NULL;
    }
    int family = AF_INET;
    IronSocket fd = bind_socket(host, port, SOCK_DGRAM, &family, err);
    if (fd == IRON_INVALID_SOCKET) {
        return NULL;
    }
    IronNetUdp* handle = (IronNetUdp*)iron_alloc(sizeof(IronNetUdp));
    handle->fd = fd;
    handle->closed = 0;
    handle->family = family;
    return (void*)handle;
}

int iron_net_udp_connect(void* ptr, IronStr addr, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return 0;
    }
    IronNetUdp* sock = (IronNetUdp*)ptr;
    char host[256];
    char port[32];
    if (!split_addr(addr, host, sizeof(host), port, sizeof(port))) {
        net_set_msg(err, "expected address in `host:port` form");
        return 0;
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = sock->family;
    hints.ai_socktype = SOCK_DGRAM;
    struct addrinfo* result = NULL;
    const char* node = host[0] == '\0' ? NULL : host;
    if (getaddrinfo(node, port, &hints, &result) != 0 || result == NULL) {
        net_set_msg(err, "could not resolve address");
        if (result != NULL) {
            freeaddrinfo(result);
        }
        return 0;
    }
    int ok = 0;
    for (struct addrinfo* ai = result; ai != NULL; ai = ai->ai_next) {
        if (ai->ai_family != sock->family) {
            continue;
        }
        if (connect(sock->fd, ai->ai_addr, (IronSockLen)ai->ai_addrlen) == 0) {
            ok = 1;
            break;
        }
        net_set_err(err, "could not connect UDP socket");
    }
    freeaddrinfo(result);
    if (!ok) {
        if (err != NULL && err->len == 0) {
            net_set_msg(err, "could not connect UDP socket");
        }
        return 0;
    }
    return 1;
}

int64_t iron_net_udp_send_to(void* ptr, IronNetBytes data, IronStr addr,
                             IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return -1;
    }
    IronNetUdp* sock = (IronNetUdp*)ptr;
    char host[256];
    char port[32];
    if (!split_addr(addr, host, sizeof(host), port, sizeof(port))) {
        net_set_msg(err, "expected address in `host:port` form");
        return -1;
    }
    struct addrinfo hints;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = sock->family;
    hints.ai_socktype = SOCK_DGRAM;
    struct addrinfo* result = NULL;
    const char* node = host[0] == '\0' ? NULL : host;
    if (getaddrinfo(node, port, &hints, &result) != 0 || result == NULL) {
        net_set_msg(err, "could not resolve destination address");
        if (result != NULL) {
            freeaddrinfo(result);
        }
        return -1;
    }
    int64_t sent_total = -1;
    for (struct addrinfo* ai = result; ai != NULL; ai = ai->ai_next) {
        if (ai->ai_family != sock->family) {
            continue;
        }
        int sent = sendto(sock->fd, (const char*)data.data, (int)data.len, 0,
                          ai->ai_addr, (IronSockLen)ai->ai_addrlen);
        if (sent >= 0) {
            sent_total = (int64_t)sent;
            break;
        }
        net_set_err(err, "could not send datagram");
    }
    freeaddrinfo(result);
    if (sent_total < 0 && (err == NULL || err->len == 0)) {
        net_set_msg(err, "could not send datagram");
    }
    return sent_total;
}

int64_t iron_net_udp_send(void* ptr, IronNetBytes data, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return -1;
    }
    IronNetUdp* sock = (IronNetUdp*)ptr;
    int sent = send(sock->fd, (const char*)data.data, (int)data.len, 0);
    if (sent < 0) {
        net_set_err(err, "could not send datagram");
        return -1;
    }
    return (int64_t)sent;
}

int64_t iron_net_udp_recv_from(void* ptr, size_t max, IronString* data_out,
                               IronString* from_out, IronString* err) {
    if (ptr == NULL) {
        net_set_msg(err, "socket is closed");
        return -1;
    }
    IronNetUdp* sock = (IronNetUdp*)ptr;
    if (max == 0 || max > 65535u) {
        max = 65535u;
    }
    uint8_t* buf = (uint8_t*)malloc(max);
    if (buf == NULL) {
        net_set_msg(err, "out of memory receiving datagram");
        return -1;
    }
    struct sockaddr_storage peer;
    IronSockLen peer_len = (IronSockLen)sizeof(peer);
    int got;
    for (;;) {
        got = recvfrom(sock->fd, (char*)buf, (int)max, 0,
                       (struct sockaddr*)&peer, &peer_len);
        if (got >= 0) {
            break;
        }
        int code = net_last_error();
        if (net_error_is_interrupted(code)) {
            continue;
        }
        if (net_error_is_would_block(code)) {
            net_set_msg(err, "receive timed out");
        } else {
            net_set_err(err, "could not receive datagram");
        }
        free(buf);
        return -1;
    }
    if (got > 0) {
        iron_string_append_str(data_out, iron_str((const char*)buf, (size_t)got));
    }
    if (!format_sockaddr((const struct sockaddr*)&peer, peer_len, from_out)) {
        iron_string_append_cstr(from_out, "");
    }
    free(buf);
    return (int64_t)got;
}

void iron_net_bytes_to_string(IronNetBytes data, IronString* out) {
    iron_string_append_str(out, iron_str((const char*)data.data, data.len));
}
