#define _GNU_SOURCE
#include <dirent.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void make_executable(const char *directory) {
    DIR *dir = opendir(directory);
    if (!dir) return;
    struct dirent *entry;
    while ((entry = readdir(dir)) != NULL) {
        if (entry->d_name[0] == '.') continue;
        char path[PATH_MAX];
        if (snprintf(path, sizeof(path), "%s/%s", directory, entry->d_name) >= (int)sizeof(path))
            continue;
        struct stat info;
        if (stat(path, &info) == 0 && S_ISREG(info.st_mode)) chmod(path, 0755);
    }
    closedir(dir);
}

int main(void) {
    make_executable("/bin");
    make_executable("/usr/bin");
    make_executable("/usr/sbin");
    make_executable("/sbin");
    chmod("/lib64/ld-linux-x86-64.so.2", 0755);
    chmod("/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2", 0755);
    char *const argv[] = {"/bin/bash", "/init.sh", NULL};
    execv(argv[0], argv);
    perror("exec /bin/bash");
    return 127;
}
