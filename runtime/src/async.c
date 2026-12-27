/* Async task runtime: eager tasks backed by OS threads.
   Tasks own a result buffer of a compile-time-known size; awaiting joins the
   worker and moves the result bytes into the caller's typed storage. */

#if !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#endif

#include "ironrt.h"

#include <string.h>

#if defined(_WIN32)
#include <windows.h>
#else
#include <pthread.h>
#endif

struct IronTask {
    IronTaskRun run;
    void* env;
    size_t result_size;
    void* result;
    IronTaskDropFn result_drop;
    bool completed;
#if defined(_WIN32)
    HANDLE thread;
#else
    pthread_t thread;
#endif
};

static void iron_task_execute(IronTask* task) {
    task->run(task->env, task);
    if (!task->completed && task->result_size == 0) {
        task->completed = true;
    }
}

#if defined(_WIN32)
static DWORD WINAPI iron_task_entry(LPVOID arg) {
    iron_task_execute((IronTask*)arg);
    return 0;
}
#else
static void* iron_task_entry(void* arg) {
    iron_task_execute((IronTask*)arg);
    return NULL;
}
#endif

IronTask* iron_task_spawn(IronTaskRun run, void* env, size_t result_size, IronTaskDropFn result_drop) {
    IronTask* task = (IronTask*)iron_alloc(sizeof(IronTask));
    memset(task, 0, sizeof(IronTask));
    task->run = run;
    task->env = env;
    task->result_size = result_size;
    task->result_drop = result_drop;
    if (result_size > 0) {
        task->result = iron_alloc(result_size);
        memset(task->result, 0, result_size);
    }
#if defined(_WIN32)
    task->thread = CreateThread(NULL, 0, iron_task_entry, task, 0, NULL);
    if (task->thread == NULL) {
        iron_free(task->result);
        iron_free(task);
        iron_panic(iron_str_cstr("could not spawn async task"));
    }
#else
    if (pthread_create(&task->thread, NULL, iron_task_entry, task) != 0) {
        iron_free(task->result);
        iron_free(task);
        iron_panic(iron_str_cstr("could not spawn async task"));
    }
#endif
    return task;
}

void iron_task_complete(IronTask* task, const void* result) {
    if (task == NULL) {
        return;
    }
    if (result != NULL && task->result_size > 0 && task->result != NULL) {
        memcpy(task->result, result, task->result_size);
    }
    task->completed = true;
}

static void iron_task_join(IronTask* task) {
#if defined(_WIN32)
    WaitForSingleObject(task->thread, INFINITE);
    CloseHandle(task->thread);
#else
    pthread_join(task->thread, NULL);
#endif
}

void iron_task_wait_into(IronTask* task, void* out, size_t out_size) {
    if (task == NULL) {
        iron_panic(iron_str_cstr("cannot await a null task"));
    }
    iron_task_join(task);
    if (task->result_size > 0) {
        if (!task->completed) {
            iron_panic(iron_str_cstr("async task exited without a result"));
        }
        if (out == NULL || out_size != task->result_size) {
            iron_panic(iron_str_cstr("async task result size mismatch"));
        }
        memcpy(out, task->result, task->result_size);
        iron_free(task->result);
    }
    iron_free(task);
}

void iron_task_drop(size_t handle) {
    IronTask* task = (IronTask*)handle;
    if (task == NULL) {
        return;
    }
    iron_task_join(task);
    if (task->result_size > 0 && task->result != NULL) {
        if (task->completed && task->result_drop != NULL) {
            task->result_drop(task->result);
        }
        iron_free(task->result);
    }
    iron_free(task);
}
