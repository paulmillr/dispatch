// The helper linked into the app (helper/bin src/surface.rs): the app's surface as envelopes, the same
// bytes as over the helper process's standard input and output. Also in that library: the app's signing with an
// imported key file (helper/linked key.rs).
#ifndef DISPATCH_HELPER_H
#define DISPATCH_HELPER_H
#include <stddef.h>
#include <stdint.h>

typedef struct dispatch_helper dispatch_helper;

/* Starts the helper. receive(context, bytes, size) gets the bytes it writes, on a thread of its own, then once
   (context, NULL, 0) when it ended. NULL when it could not start. capture is its recording pattern, or NULL. */
dispatch_helper *dispatch_helper_open(void (*receive)(void *context, const uint8_t *bytes, size_t size), void *context, const char *capture);
/* A recorded case's helper start (capture builds only); where it stopped is returned by close. */
dispatch_helper *dispatch_replay_open(void (*receive)(void *context, const uint8_t *bytes, size_t size), void *context, const char *folder, uint64_t start);
/* Sends the app's bytes: 0, or -1 when the helper ended. */
int32_t dispatch_helper_send(dispatch_helper *helper, const uint8_t *bytes, size_t size);
/* Ends the helper, once, with no send running; the last receive has come when it returns.
   0 when complete, otherwise a replay failure with its NUL-terminated message, cut to room. */
int32_t dispatch_helper_close(dispatch_helper *helper, char *message, size_t room);
/* Internal Debug/capture journal. Observation is never a business protocol command. */
dispatch_helper *dispatch_helper_journal_open(void (*receive)(void *, const uint8_t *, size_t), void *context, const char *capture);
int32_t dispatch_helper_observe(dispatch_helper *, uint64_t source, uint64_t epoch, uint32_t operation, int64_t value, const uint8_t *, size_t, dispatch_helper *owner);

/* ssh.open's in-process SSH (helper/ssh src/client/engine.rs, the contract): the app's engine (Mobile/Transport's Swift
   SSHEngine), registered once before the first dispatch_helper_open; the helper calls it, it answers through the
   dispatch_ssh_* functions. Same field order as engine.rs Table. Handles (session, key, shell, question) are the
   engine's; tokens (last arguments) the helper's. Every operation ends with exactly one last callback. */
#include <stdbool.h>
/* Borrowed UTF-8 for this call only. NULL data means absent, distinct from a present empty value. */
typedef struct DispatchSshBytes {
    const uint8_t *data;
    size_t count;
} DispatchSshBytes;

typedef struct DispatchSshEngine {
    void *context;
    void (*connect)(void *ctx, const char *host, uint16_t port, uint32_t timeout_ms, uint32_t keepalive_ms, uint32_t keepalive_max, void *connect_token);
    void (*cancel_connect)(void *ctx, void *connect_token);
    void (*answer_host_key)(void *ctx, void *question, bool trust);
    void (*close)(void *ctx, void *session);
    void (*release)(void *ctx, void *session);
    size_t (*peer)(void *ctx, void *session, char *out, size_t capacity);
    void (*auth_password)(void *ctx, void *session, DispatchSshBytes user, DispatchSshBytes password, void *login_token);
    void (*auth_key)(void *ctx, void *session, DispatchSshBytes user, void *key, bool direct, void *login_token);
    void (*auth_signer)(void *ctx, void *session, DispatchSshBytes user, const uint8_t *blob, size_t count, bool direct, void *login_token);
    void (*auth_keyboard_interactive)(void *ctx, void *session, DispatchSshBytes user, void *login_token);
    void (*answer_signature)(void *ctx, void *question, const uint8_t *signature, size_t count);
    void (*answer_prompt)(void *ctx, void *question, const DispatchSshBytes *answers, size_t count);
    void (*exec)(void *ctx, void *session, DispatchSshBytes command, void *channel_token);
    void *(*shell)(void *ctx, void *session, const char *term, uint32_t columns, uint32_t rows, DispatchSshBytes command, void *channel_token);
    void (*resize)(void *ctx, void *shell, uint32_t columns, uint32_t rows);
    void (*release_shell)(void *ctx, void *shell);
    void *(*parse_key)(void *ctx, const uint8_t *file, size_t count, DispatchSshBytes passphrase, void *parse_token);
    void (*release_key)(void *ctx, void *key);
    bool (*direct_login)(void *ctx, const char *host, uint16_t port, DispatchSshBytes user, DispatchSshBytes key);
    void (*login_answered)(void *ctx, const char *host, uint16_t port, DispatchSshBytes user, DispatchSshBytes key, int32_t login);
} DispatchSshEngine;
/* Registers the table (it must live for the process); false when one was registered already. */
bool dispatch_helper_ssh_engine(const DispatchSshEngine *table);
/* A client (SshOpenParams.client) whose hardware key the helper keeps between its logins: held when its run begins, not
   held when it ended, which frees the key. NULL: every kept key goes, the clients stay held. */
void dispatch_helper_ssh_client(const char *client, bool held);
void dispatch_ssh_host_key(void *connect_token, const char *algorithm, const char *fingerprint, const char *openssh, void *question);
void dispatch_ssh_connected(void *connect_token, void *session, int32_t code, const char *message);
void dispatch_ssh_disconnected(void *connect_token, int32_t code, const char *message);
void dispatch_ssh_sign(void *login_token, const uint8_t *data, size_t count, void *question);
void dispatch_ssh_prompt(void *login_token, const char *name, const char *instruction, const char *const *texts, const bool *echo, size_t count, void *question);
void dispatch_ssh_auth_done(void *login_token, int32_t outcome, uint32_t remaining, bool partial, const char *message);
void dispatch_ssh_key_parsed(void *parse_token, int32_t code, const char *message, const char *algorithm, const char *public_key, const char *fingerprint);
void dispatch_ssh_opened(void *channel_token, int32_t fd, int32_t code, const char *message);
void dispatch_ssh_stderr(void *channel_token, const uint8_t *data, size_t count);
void dispatch_ssh_exited(void *channel_token, int32_t kind, uint32_t status, const char *words);
#endif
