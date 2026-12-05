/* SPDX-License-Identifier: MIT */
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#ifdef RECOMPLAUNCHER_WITH_SEED
#include <errno.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

/* The native SDK supplies this system service. It returns on failure. */
int sceSystemServiceLoadExec(const char *path, char *const arguments[]);
#ifdef RECOMPLAUNCHER_WITH_SEED
#define STORAGE_PARENT "/data/homebrew"
#define STORAGE_ROOT STORAGE_PARENT "/PPSA83603"
#define SEED_ROOT "/app0/data-seed"
#define PROFILE_INDEX "/profiles/profiles.lst"
#define LIBRARY_EXE "/prefix/drive_c/RecompLauncher/recomp-launcher-ps5.exe"
#define RESTART_FLAG "/restart.flag"

int rl_prepare_storage(const char *source, const char *parent, const char *root, const char **step);
int rl_sync_runtime(const char *source, const char *root, const char **step);

#include "rl_problem.h"

static int library_ready(const char *index)
{
    int fd = open(index, O_RDONLY | O_NOFOLLOW);
    if (fd < 0) return 0;
    struct stat info;
    int result = fstat(fd, &info);
    int error = errno;
    close(fd);
    if (result == 0 && S_ISREG(info.st_mode)) return 1;
    errno = result == 0 ? EINVAL : error;
    return 0;
}

static void boot_log(const char *stage, int status)
{
    char line[128];
    int length = snprintf(line, sizeof(line), "RecompLauncher %s status=%d\n", stage, status);
    if (length <= 0 || (size_t)length >= sizeof(line)) return;
    int fd = open(STORAGE_ROOT "/startup.log", O_WRONLY | O_CREAT | O_APPEND | O_NOFOLLOW, 0644);
    if (fd >= 0) {
        (void)write(fd, line, (size_t)length);
        close(fd);
        return;
    }
    fputs(line, stderr);
}

static int storage_root_exists(void)
{
    /* Same check prefix_seed.c makes: a real folder, not a link. */
    int fd = open(STORAGE_ROOT, O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
    if (fd < 0) return 0;
    close(fd);
    return 1;
}
#endif

/* Keep the target pointers in the PS5 linker's read-only relocation section. */
#if defined(__clang__) && defined(__ELF__)
__attribute__((used))
#endif
static const char *const targets[] = { "/app0/runtime/pw_runner.bin", "exit" };

#ifdef RECOMPLAUNCHER_WITH_SEED
/* A startup failure the user should hear about: log it, show a PS5 notification and leave
 * RECOMPLAUNCHER-PROBLEM.txt explaining it (when the storage folder exists), then go home. */
static int fail_to_home(const char *stage, int code)
{
    boot_log(stage, code);
    (void)rl_problem_report(storage_root_exists() ? STORAGE_ROOT : NULL, stage, code);
    (void)sceSystemServiceLoadExec(targets[1], NULL);
    return 1;
}
#endif

int main(int argc, char **argv)
{
    char default_profile[] = "profile=recomplauncher-library";
    char default_cycle[] = "cycle=1";
    char *arguments[] = { default_profile, default_cycle, NULL };
    const char *target = targets[0];
    char *const *target_arguments = arguments;

    /* On PS5, sceSystemServiceLoadExec(path, argv) passes arguments starting at
     * argv[0] without prepending an executable name, matching pw_wine_launch_parse. */
    for (int i = 0; i < argc; ++i) {
        if (!argv[i]) continue;
        if (strcmp(argv[i], "launcher=1") == 0) {
#ifdef RECOMPLAUNCHER_WITH_SEED
            if (unlink(STORAGE_ROOT RESTART_FLAG) == 0) {
                /* RecompLauncher requested a clean restart (e.g. to apply Frame Generation). */
                boot_log("restart-requested", 0);
                arguments[0] = default_profile;
                arguments[1] = default_cycle;
                break;
            }
#endif
            /* Wine asked to return after an exit or startup failure. */
            target = targets[1];
            target_arguments = NULL;
            break;
        }
        if (strncmp(argv[i], "profile=", 8) == 0 && argv[i][8] != '\0') {
            arguments[0] = argv[i];
        } else if (strncmp(argv[i], "cycle=", 6) == 0 && argv[i][6] != '\0') {
            arguments[1] = argv[i];
        }
    }

#ifdef RECOMPLAUNCHER_WITH_SEED
    if (target_arguments) {
        /* Make the storage folder first, so that even a failure below has a startup.log (and a
         * problem file) to explain it; prepare_storage reports why when this does not work. */
        (void)mkdir(STORAGE_PARENT, 0777);
        (void)mkdir(STORAGE_ROOT, 0777);
        boot_log("storage-start", (int)getuid());
        if (!library_ready(STORAGE_ROOT PROFILE_INDEX) || !library_ready(STORAGE_ROOT LIBRARY_EXE)) {
            const char *failed_step = "storage-seed";
            if (rl_prepare_storage(SEED_ROOT, STORAGE_PARENT, STORAGE_ROOT, &failed_step) != 0) {
                int error = errno;
                /* As the sandbox user the copy may be refused where the system owns the folder
                 * or its files (a ProsperoStore install, an FTP upload, an older version).
                 * pw_runner.bin finishes the setup once Lapy has elevated it; nothing else
                 * (a full disk, a broken package) is fixed by that. */
                if (!storage_root_exists() || (error != EPERM && error != EACCES))
                    return fail_to_home(failed_step, error);
                boot_log("storage-seed-deferred", error);
            } else if (!library_ready(STORAGE_ROOT PROFILE_INDEX) || !library_ready(STORAGE_ROOT LIBRARY_EXE)) {
                /* A half-copied setup from an earlier start: the runner fills in what is missing. */
                boot_log("storage-seed-deferred", errno);
            }
        } else {
            const char *failed_step = "runtime-sync";
            int synced = rl_sync_runtime(SEED_ROOT, STORAGE_ROOT, &failed_step);
            if (synced < 0) {
                /* Under PS5 UID 1 sandbox, overwriting UID 0 files returns EPERM/EACCES;
                 * pw_runner.bin repeats the sync immediately after Lapy elevates to UID 0. */
                if (errno == EPERM || errno == EACCES) {
                    boot_log("runtime-sync-deferred", 0);
                } else {
                    boot_log(failed_step, errno);
                }
            } else if (synced > 0) {
                boot_log("runtime-updated", 0);
            }
        }
        boot_log("runner-start", 0);
    }
#endif

    int result = sceSystemServiceLoadExec(target, target_arguments);
#ifdef RECOMPLAUNCHER_WITH_SEED
    if (target_arguments) return fail_to_home("load-exec-returned", result);
    boot_log("load-exec-returned", result);
#endif
    fprintf(stderr, "RecompLauncher: could not load %s (0x%08x)\n", target, (unsigned int)result);
    return 1;
}
