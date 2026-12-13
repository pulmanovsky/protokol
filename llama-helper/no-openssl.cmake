# The helper never uses OpenSSL; Homebrew's OpenSSL 4 breaks llama.cpp's vendored cpp-httplib
set(CMAKE_DISABLE_FIND_PACKAGE_OpenSSL TRUE)
set(LLAMA_OPENSSL OFF CACHE BOOL "" FORCE)
