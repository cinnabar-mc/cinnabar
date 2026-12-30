# In script mode the working directory is the build directory. During configure,
# EXPECTED_HASH lets CMake reuse each file only if it still matches the pin.
file(READ "${CMAKE_CURRENT_LIST_DIR}/../runtime.json" runtime)
string(JSON count LENGTH "${runtime}" bds_translation network_adapter files)
math(EXPR last "${count} - 1")
set(directory "${CMAKE_BINARY_DIR}/android-network")
set(upstream "${directory}/upstream")
file(MAKE_DIRECTORY "${upstream}")
foreach(index RANGE ${last})
    foreach(field name url sha256)
        string(JSON ${field} GET "${runtime}" bds_translation network_adapter files ${index} ${field})
    endforeach()
    file(DOWNLOAD "${url}" "${upstream}/${name}" EXPECTED_HASH "SHA256=${sha256}" TLS_VERIFY ON)
endforeach()
