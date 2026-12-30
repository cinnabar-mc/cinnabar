# On the four-job Android build, leave a slot for mainobj so its long
# gtkclass.c compile can overlap the dynamic recompiler passes.
get_property(box64_has_pools GLOBAL PROPERTY JOB_POOLS SET)
if(CMAKE_GENERATOR STREQUAL "Ninja" AND CINNABAR_BUILD_JOBS STREQUAL "4"
        AND NOT box64_has_pools AND NOT DEFINED CMAKE_JOB_POOLS
        AND NOT DEFINED CMAKE_JOB_POOL_COMPILE)
    set_property(GLOBAL PROPERTY JOB_POOLS "box64_passes=3")
    set(CMAKE_JOB_POOL_COMPILE box64_passes)
    cmake_language(DEFER CALL set_property TARGET mainobj PROPERTY JOB_POOL_COMPILE)
endif()
