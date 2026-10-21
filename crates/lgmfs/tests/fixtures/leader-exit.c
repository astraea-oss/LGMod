// The main Linux thread exits before its process. Models a runtime which keeps
// shutdown/flush threads alive after its leader exits. No game, Wine or FUSE.
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <unistd.h>

static const char *release_path;
static int final_code;
static void *finish(void *unused) {
    (void)unused;
    for (int i = 0; i < 1000 && access(release_path, F_OK); ++i)
        usleep(10000);
    if (final_code < 0)
        kill(getpid(), -final_code);
    exit(final_code);
}

int main(int argc, char **argv) {
    if (argc != 3)
        return 64;
    release_path = argv[1];
    final_code = atoi(argv[2]);
    pthread_t thread;
    if (pthread_create(&thread, NULL, finish, NULL))
        return 65;
    syscall(SYS_exit, 5); // Exit just the leader, NOT exit_group(5).
    return 66;
}
