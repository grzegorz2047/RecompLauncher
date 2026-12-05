/* SPDX-License-Identifier: MIT */
/* Plain-language explanations of RecompLauncher PS5 startup failures, shared by eboot.bin
 * (launcher.c) and pw_runner.bin (the prospero-win runner). A failure that sends the user back
 * to the PS5 home screen shows a PS5 notification and leaves <root>/RECOMPLAUNCHER-PROBLEM.txt,
 * so the user can see what went wrong and what to try without reading startup.log. The launcher
 * removes the file once its window opens. See ps5/TROUBLESHOOTING.md. */
#ifndef RL_PROBLEM_H
#define RL_PROBLEM_H

#include <stddef.h>

#define RL_PROBLEM_FILE "RECOMPLAUNCHER-PROBLEM.txt"

/* What a failure means for the user. All strings are static, plain English. */
struct rl_problem {
    const char *notice; /* one short sentence for the PS5 notification */
    const char *what;   /* what happened */
    const char *why;    /* why this usually happens */
    const char *steps;  /* numbered steps, one per line */
};

/* The explanation of a failure at `stage` (the startup.log stage name) with `code` (an errno or
 * the stage's own detail). Never fails: unknown stages get a general explanation. */
void rl_problem_lookup(const char *stage, int code, struct rl_problem *out);

/* The text of RECOMPLAUNCHER-PROBLEM.txt. Returns its length, or -1 when `size` is too small. */
int rl_problem_format(const char *stage, int code, const char *version, char *buf, size_t size);

/* The notification text: the notice, plus where the file is when `with_file` is set. */
int rl_problem_notice(const char *stage, int code, int with_file, char *buf, size_t size);

/* Show the notification and, when `root` is not NULL, write <root>/RECOMPLAUNCHER-PROBLEM.txt.
 * Only the first report of a process is shown and written: the first failure is the cause, the
 * ones after it are its effects. Returns 1 when the file was written, 0 otherwise. */
int rl_problem_report(const char *root, const char *stage, int code);

#endif
