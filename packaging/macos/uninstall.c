// A signed executable carries the complete script, including the file manifest.
#include <stdio.h>
#include <unistd.h>
#include "uninstall.h"

int main(void) {
    static char script[sizeof uninstall + 1];
    for (unsigned int i = 0; i < uninstall_len; i++)
        script[i] = uninstall[i];
    char *const args[] = {"bash", "-p", "-c", script, "uninstall", NULL};
    char *const env[] = {"PATH=/usr/bin:/bin:/usr/sbin:/sbin", "HOME=/var/root", NULL};
    execve("/bin/bash", args, env);
    perror("cannot start uninstaller");
    return 1;
}
