#include "sidecar.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cerrno>
#include <unistd.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/types.h>
#include <fcntl.h>
#include <filesystem>
#include <fstream>
#include <sstream>
#include <thread>
#include <chrono>

namespace fs = std::filesystem;

static pid_t g_sidecar_pid = -1;
static int g_sidecar_port = 0;

// Find the tfl-recorder binary next to the tfl executable.
static std::string find_sidecar_binary() {
    char exe_path[4096];
    ssize_t len = readlink("/proc/self/exe", exe_path, sizeof(exe_path) - 1);
    if (len <= 0) return "";
    exe_path[len] = '\0';
    std::string exe_dir = fs::path(exe_path).parent_path().string();

    // TFL_SIDECAR env override takes precedence
    if (const char* env = std::getenv("TFL_SIDECAR")) {
        if (fs::exists(env)) return env;
    }

    // Check next to the tfl executable
    std::string candidate = exe_dir + "/tfl-recorder";
    if (fs::exists(candidate)) return candidate;

    return "";  // not found
}

bool sidecar_start(const TflConfig& config) {
    if (g_sidecar_pid > 0) {
        fprintf(stderr, "[tfl] Sidecar already running (pid %d)\n", g_sidecar_pid);
        return true;
    }

    std::string binary = find_sidecar_binary();
    if (binary.empty()) {
        fprintf(stderr, "[tfl] Sidecar binary not found\n");
        return false;
    }

    // Create a pipe to read stdout (for PORT= line)
    int pipefd[2];
    if (pipe(pipefd) != 0) {
        perror("[tfl] pipe failed");
        return false;
    }

    pid_t pid = fork();
    if (pid < 0) {
        perror("[tfl] fork failed");
        close(pipefd[0]);
        close(pipefd[1]);
        return false;
    }

    if (pid == 0) {
        // Child process
        close(pipefd[0]);  // close read end

        // Redirect stdout to pipe (the parent reads PORT= from it)
        dup2(pipefd[1], STDOUT_FILENO);
        close(pipefd[1]);

        // Redirect stderr to a log file so sidecar logs survive even when
        // the parent has no terminal (e.g. launched from a .desktop file).
        // Otherwise tracing writes to stderr, which can itself hit a broken
        // pipe and spam "Unable to write an event to the Writer".
        std::string log_path = config.cache_dir + "/tfl-recorder.log";
        int log_fd = open(log_path.c_str(), O_WRONLY | O_CREAT | O_APPEND, 0644);
        if (log_fd >= 0) {
            dup2(log_fd, STDERR_FILENO);
            close(log_fd);
        }

        // NOTE: TflConfig.recording_dir is added in Task 8. Until then the
        // child inherits the parent environment; the sidecar defaults
        // TFL_RECORDING_DIR to ~/Documents/tfl-recordings on its own.

        // Pass speaker identification setting to sidecar via env var.
        setenv("TFL_SPEAKER_IDENTIFICATION",
               config.speaker_identification ? "true" : "false", 1);

        // Pass LLM summarization settings to the sidecar.
        if (!config.llm_endpoint.empty()) {
            setenv("TFL_LLM_ENDPOINT", config.llm_endpoint.c_str(), 1);
        }
        if (!config.llm_api_key.empty()) {
            setenv("TFL_LLM_API_KEY", config.llm_api_key.c_str(), 1);
        }
        if (!config.llm_model.empty()) {
            setenv("TFL_LLM_MODEL", config.llm_model.c_str(), 1);
        }

        // exec the sidecar
        execl(binary.c_str(), "tfl-recorder", (char*)nullptr);
        // execl only returns on error
        perror("[tfl] execl failed");
        _exit(127);
    }

    // Parent process
    close(pipefd[1]);  // close write end
    g_sidecar_pid = pid;

    // Make the read end non-blocking so our timeout is effective.
    // (A blocking read() would never reach the timeout check below if the
    // child hangs without writing or closing stdout.)
    int flags = fcntl(pipefd[0], F_GETFL, 0);
    fcntl(pipefd[0], F_SETFL, flags | O_NONBLOCK);

    // Read port from stdout (first line: PORT=NNNN)
    char buf[256];
    std::string output;
    auto start_time = std::chrono::steady_clock::now();

    while (true) {
        ssize_t n = read(pipefd[0], buf, sizeof(buf) - 1);
        if (n > 0) {
            buf[n] = '\0';
            output += buf;
            // Break once we have the full PORT= line (including newline)
            auto port_pos = output.find("PORT=");
            if (port_pos != std::string::npos &&
                output.find('\n', port_pos) != std::string::npos) {
                break;
            }
            // keep reading — more data may follow
        } else if (n == 0) {
            break;  // EOF — child closed stdout
        } else {
            // n < 0: EAGAIN/EWOULDBLOCK (no data yet) or EINTR — retry after sleep
            if (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
                fprintf(stderr, "[tfl] read from sidecar pipe failed: %s\n",
                        strerror(errno));
                break;
            }
        }

        // Timeout after 10 seconds
        if (std::chrono::steady_clock::now() - start_time > std::chrono::seconds(10)) {
            fprintf(stderr, "[tfl] Sidecar startup timeout\n");
            close(pipefd[0]);
            sidecar_stop();
            return false;
        }

        std::this_thread::sleep_for(std::chrono::milliseconds(50));
    }
    close(pipefd[0]);

    // Parse PORT=NNNN
    auto pos = output.find("PORT=");
    if (pos == std::string::npos) {
        fprintf(stderr, "[tfl] Sidecar didn't output PORT line\n");
        sidecar_stop();
        return false;
    }

    std::string port_str = output.substr(pos + 5);
    auto newline = port_str.find('\n');
    if (newline != std::string::npos) port_str = port_str.substr(0, newline);

    g_sidecar_port = std::atoi(port_str.c_str());
    if (g_sidecar_port <= 0) {
        fprintf(stderr, "[tfl] Invalid sidecar port: %s\n", port_str.c_str());
        sidecar_stop();
        return false;
    }

    fprintf(stderr, "[tfl] Sidecar started (pid %d, port %d)\n",
            g_sidecar_pid, g_sidecar_port);
    return true;
}

void sidecar_stop() {
    if (g_sidecar_pid <= 0) return;

    fprintf(stderr, "[tfl] Stopping sidecar (pid %d)\n", g_sidecar_pid);

    kill(g_sidecar_pid, SIGTERM);

    // Wait up to 5 seconds for graceful exit
    for (int i = 0; i < 50; i++) {
        int status;
        pid_t result = waitpid(g_sidecar_pid, &status, WNOHANG);
        if (result == g_sidecar_pid || result == -1) {
            g_sidecar_pid = -1;
            g_sidecar_port = 0;
            return;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }

    // Force kill
    fprintf(stderr, "[tfl] Sidecar didn't exit, SIGKILL\n");
    kill(g_sidecar_pid, SIGKILL);
    waitpid(g_sidecar_pid, nullptr, 0);
    g_sidecar_pid = -1;
    g_sidecar_port = 0;
}

bool sidecar_is_running() {
    if (g_sidecar_pid <= 0) return false;

    // Check if process is alive
    int status;
    pid_t result = waitpid(g_sidecar_pid, &status, WNOHANG);
    if (result != 0) {
        // Process exited (result == pid) or error (result == -1)
        g_sidecar_pid = -1;
        g_sidecar_port = 0;
        return false;
    }

    return true;
}

int sidecar_get_port() {
    return g_sidecar_port;
}

std::string sidecar_health_check() {
    if (!sidecar_is_running() || g_sidecar_port <= 0) return "";

    // We use a simple approach: no curl dependency in C++.
    // The injected JS can fetch /health directly once it has the port.
    // For C++ health checks, we just verify the process is alive.
    // A full HTTP check would require libcurl; we avoid that for now.
    return sidecar_is_running() ? "{\"status\":\"ok\"}" : "";
}

bool sidecar_restart(const TflConfig& config) {
    sidecar_stop();
    std::this_thread::sleep_for(std::chrono::seconds(1));
    return sidecar_start(config);
}
