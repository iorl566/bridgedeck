/*
 * Thin C bridge between the Rust crate and the vendored QuickJS engine.
 *
 * The JS prelude runs inside the engine and dispatches every page/locator call
 * through __bbPage(name, argsJson); logs go through __bbLog(level, text). Both
 * callbacks are synchronous: the Rust side performs the blocking daemon RPC
 * (or a fake host in tests) and returns a JSON reply string.
 */
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#include "quickjs.h"

typedef struct BbHost {
    void *opaque;
    char *(*page)(void *opaque, const char *name, size_t name_len,
                  const char *args, size_t args_len);
    void (*log)(void *opaque, const char *level, size_t level_len,
                const char *text, size_t text_len);
    void (*free_string)(void *opaque, char *text);
    int (*interrupted)(void *opaque);
} BbHost;

typedef struct BbEvalResult {
    int ok;
    char *payload;
    char *name;
    char *stack;
} BbEvalResult;

static char *dup_bytes(const char *data, size_t len) {
    char *copy = (char *)malloc(len + 1);
    if (!copy) {
        return NULL;
    }
    if (len > 0 && data != NULL) {
        memcpy(copy, data, len);
    }
    copy[len] = '\0';
    return copy;
}

static JSValue bb_page(JSContext *ctx, JSValueConst this_val, int argc,
                       JSValueConst *argv) {
    BbHost *host = (BbHost *)JS_GetContextOpaque(ctx);
    const char *name = NULL;
    const char *args = NULL;
    size_t name_len = 0;
    size_t args_len = 0;
    char *reply;
    JSValue out;

    (void)this_val;
    if (host == NULL || host->page == NULL) {
        return JS_ThrowInternalError(ctx, "host page bridge unavailable");
    }
    if (argc < 2) {
        return JS_ThrowTypeError(ctx, "__bbPage expects 2 arguments");
    }
    name = JS_ToCStringLen(ctx, &name_len, argv[0]);
    args = JS_ToCStringLen(ctx, &args_len, argv[1]);
    if (name == NULL || args == NULL) {
        if (name != NULL) {
            JS_FreeCString(ctx, name);
        }
        if (args != NULL) {
            JS_FreeCString(ctx, args);
        }
        return JS_EXCEPTION;
    }
    reply = host->page(host->opaque, name, name_len, args, args_len);
    JS_FreeCString(ctx, name);
    JS_FreeCString(ctx, args);
    if (reply == NULL) {
        return JS_ThrowInternalError(ctx, "host page call failed");
    }
    out = JS_NewStringLen(ctx, reply, strlen(reply));
    host->free_string(host->opaque, reply);
    return out;
}

static JSValue bb_log(JSContext *ctx, JSValueConst this_val, int argc,
                      JSValueConst *argv) {
    BbHost *host = (BbHost *)JS_GetContextOpaque(ctx);
    const char *level = NULL;
    const char *text = NULL;
    size_t level_len = 0;
    size_t text_len = 0;

    (void)this_val;
    if (host == NULL || host->log == NULL || argc < 2) {
        return JS_UNDEFINED;
    }
    level = JS_ToCStringLen(ctx, &level_len, argv[0]);
    text = JS_ToCStringLen(ctx, &text_len, argv[1]);
    if (level == NULL || text == NULL) {
        if (level != NULL) {
            JS_FreeCString(ctx, level);
        }
        if (text != NULL) {
            JS_FreeCString(ctx, text);
        }
        /* A failed conversion may have queued an exception; the log helper
         * must never turn a console call into a script failure. */
        {
            JSValue pending = JS_GetException(ctx);
            JS_FreeValue(ctx, pending);
        }
        return JS_UNDEFINED;
    }
    host->log(host->opaque, level, level_len, text, text_len);
    JS_FreeCString(ctx, level);
    JS_FreeCString(ctx, text);
    return JS_UNDEFINED;
}

static int bb_interrupt(JSRuntime *rt, void *opaque) {
    BbHost *host = (BbHost *)opaque;
    (void)rt;
    return (host != NULL && host->interrupted != NULL)
               ? host->interrupted(host->opaque)
               : 0;
}

static void install_global(JSContext *ctx, const char *name, JSCFunction *fn) {
    JSValue global = JS_GetGlobalObject(ctx);
    JSValue value = JS_NewCFunction(ctx, fn, name, 2);
    if (JS_IsException(value)) {
        JSValue pending = JS_GetException(ctx);
        JS_FreeValue(ctx, pending);
    } else {
        /* JS_SetPropertyStr takes ownership of value, even when it throws. */
        JS_SetPropertyStr(ctx, global, name, value);
    }
    JS_FreeValue(ctx, global);
}

static void take_exception(JSContext *ctx, JSValueConst exc, BbEvalResult *out) {
    const char *text;
    size_t len = 0;
    int threw = 0;

    if (JS_IsObject(exc)) {
        JSValue message = JS_GetPropertyStr(ctx, exc, "message");
        JSValue name = JS_GetPropertyStr(ctx, exc, "name");
        JSValue stack = JS_GetPropertyStr(ctx, exc, "stack");
        threw = JS_IsException(message) || JS_IsException(name) ||
                JS_IsException(stack);
        if (!threw) {
            if (JS_IsString(message)) {
                text = JS_ToCStringLen(ctx, &len, message);
                if (text != NULL) {
                    out->payload = dup_bytes(text, len);
                    JS_FreeCString(ctx, text);
                }
            }
            if (JS_IsString(name)) {
                text = JS_ToCStringLen(ctx, &len, name);
                if (text != NULL) {
                    out->name = dup_bytes(text, len);
                    JS_FreeCString(ctx, text);
                }
            }
            if (JS_IsString(stack)) {
                text = JS_ToCStringLen(ctx, &len, stack);
                if (text != NULL) {
                    out->stack = dup_bytes(text, len);
                    JS_FreeCString(ctx, text);
                }
            }
            JS_FreeValue(ctx, message);
            JS_FreeValue(ctx, name);
            JS_FreeValue(ctx, stack);
        } else {
            JSValue pending = JS_GetException(ctx);
            JS_FreeValue(ctx, pending);
        }
    }
    if (out->payload == NULL) {
        text = JS_ToCStringLen(ctx, &len, exc);
        if (text != NULL) {
            out->payload = dup_bytes(text, len);
            JS_FreeCString(ctx, text);
        }
    }
    if (out->payload == NULL) {
        out->payload = dup_bytes("unknown QuickJS error", 21);
    }
}

void bb_eval(const char *source, size_t source_len, const char *filename,
             BbHost *host, size_t memory_limit, size_t stack_limit,
             BbEvalResult *out) {
    JSRuntime *rt;
    JSContext *ctx;
    JSValue value;

    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (out == NULL) {
        return;
    }
    rt = JS_NewRuntime();
    if (rt == NULL) {
        out->payload = dup_bytes("failed to create QuickJS runtime", 31);
        return;
    }
    JS_SetMemoryLimit(rt, memory_limit);
    JS_SetMaxStackSize(rt, stack_limit);
    JS_SetRuntimeOpaque(rt, (void *)host);
    JS_SetInterruptHandler(rt, bb_interrupt, (void *)host);
    ctx = JS_NewContext(rt);
    if (ctx == NULL) {
        JS_FreeRuntime(rt);
        out->payload = dup_bytes("failed to create QuickJS context", 31);
        return;
    }
    JS_SetContextOpaque(ctx, (void *)host);
    install_global(ctx, "__bbPage", bb_page);
    install_global(ctx, "__bbLog", bb_log);

    value = JS_Eval(ctx, source, source_len, filename, JS_EVAL_TYPE_GLOBAL);
    if (JS_IsException(value)) {
        JSValue exc = JS_GetException(ctx);
        take_exception(ctx, exc, out);
        JS_FreeValue(ctx, exc);
        out->ok = 0;
    } else {
        const char *text;
        size_t len = 0;
        text = JS_ToCStringLen(ctx, &len, value);
        if (text != NULL) {
            out->payload = dup_bytes(text, len);
            JS_FreeCString(ctx, text);
        }
        out->ok = 1;
        if (out->payload == NULL) {
            out->payload = dup_bytes("null", 4);
        }
    }
    JS_FreeValue(ctx, value);
    JS_SetInterruptHandler(rt, NULL, NULL);
    JS_FreeContext(ctx);
    JS_FreeRuntime(rt);
}

void bb_free_eval(BbEvalResult *out) {
    if (out == NULL) {
        return;
    }
    free(out->payload);
    free(out->name);
    free(out->stack);
    out->payload = NULL;
    out->name = NULL;
    out->stack = NULL;
}
