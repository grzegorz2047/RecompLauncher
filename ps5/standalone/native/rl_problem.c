/* SPDX-License-Identifier: MIT */
#include "rl_problem.h"

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#ifndef RECOMPLAUNCHER_VERSION
#define RECOMPLAUNCHER_VERSION "unknown"
#endif

#ifndef O_NOFOLLOW
#define O_NOFOLLOW 0
#endif

#define GUIDE "https://github.com/grzegorz2047/RecompLauncher/blob/ps5-port/ps5/TROUBLESHOOTING.md"
#define FILE_SHOWN "/data/homebrew/PPSA83603/" RL_PROBLEM_FILE

#define REINSTALL \
    "1. Download RecompLauncher again from ProsperoStore or its GitHub Releases page.\n" \
    "2. If you use the .ffpkg image, unzip PPSA83603-....ffpkg.zip on your PC first and copy only\n" \
    "   PPSA83603.ffpkg to /mnt/ext1/. Do not copy the .zip.\n" \
    "3. Install it one way only: ProsperoStore or the .ffpkg image, not both.\n"

#define HALF_INSTALLED \
    "1. Connect to the PS5 with an FTP program (for example FileZilla) and open /data/homebrew/PPSA83603.\n" \
    "2. Rename the folder \"prefix\" to \"prefix-old\" and \"profiles\" to \"profiles-old\".\n" \
    "   Nothing is deleted: your saves and games stay in prefix-old/drive_c/.\n" \
    "3. Start RecompLauncher again. It sets itself up from scratch.\n" \
    "4. When it works, copy your games and saves back and delete the -old folders.\n"

#define FULL_DISK \
    "1. Free up some space on the PS5's internal storage (for example move games or videos).\n" \
    "2. Connect to the PS5 with an FTP program (for example FileZilla) and open /data/homebrew/PPSA83603.\n" \
    "3. Rename the folder \"prefix\" to \"prefix-old\" and \"profiles\" to \"profiles-old\".\n" \
    "4. Start RecompLauncher again. It sets itself up from scratch.\n"

#define PERMISSIONS \
    "1. Connect to the PS5 with an FTP program (for example FileZilla) and open /data/homebrew.\n" \
    "2. Open the PPSA83603 folder. Rename \"prefix\" to \"prefix-old\" and \"profiles\" to \"profiles-old\"\n" \
    "   (they are half-copied; nothing is deleted).\n" \
    "3. Go back to /data/homebrew, right-click PPSA83603 -> File permissions..., type 777 and press OK.\n" \
    "4. Start RecompLauncher again.\n" \
    "5. If you installed RecompLauncher from ProsperoStore and this keeps happening, try the .ffpkg image instead.\n"

#define JAILBREAK \
    "1. After every PS5 restart, run your jailbreak again (etaHEN + kstuff + elfldr) and wait until it is ready.\n" \
    "2. Make sure elfldr is running and listens on port 9021.\n" \
    "3. Do not load a separate Lapy JB daemon yourself: RecompLauncher brings its own.\n" \
    "4. Start RecompLauncher again.\n" \
    "5. If it still fails, your PS5 firmware may not be supported by Lapy yet. Send this file and\n" \
    "   the \"logs\" folder from /data/homebrew/PPSA83603 with your firmware and jailbreak versions.\n"

static int is(const char *a, const char *b)
{
    return a && strcmp(a, b) == 0;
}

void rl_problem_lookup(const char *stage, int code, struct rl_problem *out)
{
    if (is(stage, "storage-parent-mkdir") || is(stage, "storage-root-mkdir")) {
        out->notice = "RecompLauncher can't create /data/homebrew/PPSA83603. Run your jailbreak again, then retry.";
        out->what = "RecompLauncher could not create its folder in /data/homebrew on first start.";
        out->why = code == ENOSPC ? "The PS5's internal storage is full."
                                  : "The jailbreak is not fully loaded, so the app may not write to /data, "
                                    "or a file is in the way where the folder should be.";
        out->steps = JAILBREAK;
    } else if (is(stage, "storage-prefix-copy") || is(stage, "storage-profiles-copy") || is(stage, "storage-seed")) {
        if (code == EPERM || code == EACCES) {
            out->notice = "RecompLauncher isn't allowed to write its files. Set its folder's permissions to 777.";
            out->what = "First-time setup was not allowed to copy files into /data/homebrew/PPSA83603.";
            out->why = "The folder, or files in it, belong to the system: for example they were created by "
                       "ProsperoStore, an FTP upload or an earlier RecompLauncher version. Until it gets access, "
                       "the app may only write where everyone may.";
            out->steps = PERMISSIONS;
            return;
        }
        if (code == ENOSPC) {
            out->notice = "RecompLauncher: not enough free space on the PS5's internal storage.";
            out->what = "First-time setup ran out of space while copying files to /data/homebrew/PPSA83603.";
            out->why = "RecompLauncher copies its Windows runtime prefix to internal storage on first start, "
                       "even when the app itself is on an external drive.";
        } else {
            out->notice = "RecompLauncher: first-time setup failed while copying its files.";
            out->what = "First-time setup could not copy RecompLauncher's files to /data/homebrew/PPSA83603.";
            out->why = "The downloaded app is incomplete or damaged, or the copy was interrupted.";
        }
        out->steps = code == ENOSPC ? FULL_DISK : HALF_INSTALLED;
    } else if (is(stage, "library-incomplete")) {
        out->notice = "RecompLauncher is only half-installed. An earlier first start was interrupted.";
        out->what = "RecompLauncher's files in /data/homebrew/PPSA83603 are incomplete.";
        out->why = "A first start stopped part-way (it was not allowed to write, ran out of space, or the "
                   "console slept), and RecompLauncher could not repair the half-copied install on its own.";
        out->steps = PERMISSIONS;
    } else if (is(stage, "seed-repair-failed")) {
        out->notice = code == ENOSPC ? "RecompLauncher: not enough free space to finish its first-time setup."
                                     : "RecompLauncher couldn't finish its first-time setup.";
        out->what = "RecompLauncher could not copy the rest of its files to /data/homebrew/PPSA83603, even with full access.";
        out->why = code == ENOSPC ? "The PS5's internal storage is full."
                                  : "Something already in the folder is in the way (for example a file where a "
                                    "folder should be), so the missing files could not be added.";
        out->steps = code == ENOSPC ? FULL_DISK : HALF_INSTALLED;
    } else if (is(stage, "load-exec-returned")) {
        out->notice = "RecompLauncher: the PS5 refused to start its runtime. The app's files may be damaged.";
        out->what = "The PS5 would not start RecompLauncher's runtime (pw_runner.bin).";
        out->why = "The installed app is incomplete or damaged.";
        out->steps = REINSTALL;
    } else if (is(stage, "elevation-failed")) {
        out->what = "Lapy could not give RecompLauncher the access it needs to start Windows recompilations.";
        if (code == 61) {
            out->notice = "RecompLauncher: elfldr is not running on port 9021. Run your jailbreak again.";
            out->why = "Nothing answered on port 9021: elfldr is not loaded, or it uses another port.";
        } else if (code == 32 || code == 54 || code == 3) {
            out->notice = "RecompLauncher: Lapy refused to give access. Your firmware may not be supported yet.";
            out->why = "The Lapy helper stopped before it could help. It does this when it does not "
                       "recognise the console's firmware (it is tested on 12.02), or when another Lapy "
                       "daemon is already running.";
        } else if (code == 10) {
            out->notice = "RecompLauncher: Lapy did not answer in time. Run your jailbreak again.";
            out->why = "The Lapy helper accepted the request but did not finish within 5 seconds.";
        } else {
            out->notice = "RecompLauncher: Lapy could not give access. Run your jailbreak again.";
            out->why = "The jailbreak is not fully loaded (etaHEN, kstuff, elfldr), or the firmware is not "
                       "supported by Lapy yet.";
        }
        out->steps = JAILBREAK;
    } else if (is(stage, "library-unavailable") || is(stage, "no-fixed-profile")) {
        out->notice = "RecompLauncher can't read its own settings (profiles). Reinstalling usually fixes it.";
        out->what = "RecompLauncher could not read its profile list in /data/homebrew/PPSA83603/profiles.";
        out->why = "The profiles folder is missing, damaged or from another app.";
        out->steps = HALF_INSTALLED;
    } else if (is(stage, "wine-start-failed")) {
        out->notice = "RecompLauncher: its Windows runtime (Wine) failed to start. The app's files may be damaged.";
        out->what = "Wine, the Windows runtime inside RecompLauncher, did not start.";
        out->why = "The installed app is incomplete or damaged, or files from another version were mixed in.";
        out->steps = REINSTALL;
    } else if (is(stage, "wine-exit-early")) {
        out->notice = "RecompLauncher closed while starting. See the problem file for what to try.";
        out->what = "Wine, the Windows runtime inside RecompLauncher, closed right after it started.";
        out->why = "Most often the jailbreak is not fully loaded, so Wine has no access to its files.";
        out->steps = JAILBREAK;
    } else {
        out->notice = "RecompLauncher could not start. See the problem file for what to try.";
        out->what = "RecompLauncher stopped while starting.";
        out->why = "The reason is not one RecompLauncher knows yet.";
        out->steps = JAILBREAK;
    }
}

int rl_problem_format(const char *stage, int code, const char *version, char *buf, size_t size)
{
    struct rl_problem p;
    rl_problem_lookup(stage, code, &p);
    int n = snprintf(buf, size,
                     "RecompLauncher could not start\n"
                     "==============================\n"
                     "\n"
                     "What happened:\n  %s\n"
                     "\n"
                     "Why this usually happens:\n  %s\n"
                     "\n"
                     "What to try:\n%s"
                     "\n"
                     "Step-by-step help, and what to send if it still does not work:\n  " GUIDE "\n"
                     "\n"
                     "Technical details (please include them in a report):\n"
                     "  stage=%s code=%d (0x%08x) version=%s\n",
                     p.what, p.why, p.steps, stage ? stage : "-", code, (unsigned)code,
                     version ? version : RECOMPLAUNCHER_VERSION);
    return n < 0 || (size_t)n >= size ? -1 : n;
}

int rl_problem_notice(const char *stage, int code, int with_file, char *buf, size_t size)
{
    struct rl_problem p;
    rl_problem_lookup(stage, code, &p);
    int n = with_file ? snprintf(buf, size, "%s\nDetails: " FILE_SHOWN, p.notice) : snprintf(buf, size, "%s", p.notice);
    return n < 0 || (size_t)n >= size ? -1 : n;
}

#ifdef RL_PROBLEM_HOST
/* Host tests: the notification goes to a buffer they can read. */
char rl_problem_last_notice[1024];
static void notify(const char *text)
{
    snprintf(rl_problem_last_notice, sizeof(rl_problem_last_notice), "%s", text);
}
#else
int sceKernelSendNotificationRequest(int device, void *request, size_t size, int blocking);

static void notify(const char *text)
{
    /* The text notification layout of the PS5 SDK's userland notify sample: target_id -1 at 0x10,
     * the message from byte 45. */
    static unsigned char request[3120];
    memset(request, 0, sizeof(request));
    memset(request + 0x10, 0xff, 4);
    size_t length = strlen(text);
    if (length > 1024) length = 1024;
    memcpy(request + 45, text, length);
    (void)sceKernelSendNotificationRequest(0, request, sizeof(request), 0);
}
#endif

static int reported;

int rl_problem_report(const char *root, const char *stage, int code)
{
    if (reported) return 0;
    reported = 1;
    int saved_errno = errno;
    int written = 0;
    if (root) {
        static char text[4096];
        char path[256], tmp[272];
        int length = rl_problem_format(stage, code, NULL, text, sizeof(text));
        int n = snprintf(path, sizeof(path), "%s/" RL_PROBLEM_FILE, root);
        int m = snprintf(tmp, sizeof(tmp), "%s.tmp", path);
        if (length > 0 && n > 0 && (size_t)n < sizeof(path) && m > 0 && (size_t)m < sizeof(tmp)) {
            (void)unlink(tmp);
            int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW, 0666);
            if (fd >= 0) {
                int ok = write(fd, text, (size_t)length) == length;
                ok = close(fd) == 0 && ok;
                if (ok && rename(tmp, path) != 0) {
                    /* A file another UID owns cannot be replaced in place on the PS5. */
                    (void)unlink(path);
                    ok = rename(tmp, path) == 0;
                }
                if (!ok) (void)unlink(tmp);
                written = ok;
            }
        }
    }
    char notice[1024];
    if (rl_problem_notice(stage, code, written, notice, sizeof(notice)) > 0) notify(notice);
    errno = saved_errno;
    return written;
}
