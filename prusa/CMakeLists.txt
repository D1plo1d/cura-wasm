# PrusaSlicer's engine without its window: natively for the command line, and as WebAssembly.
# ./get.sh fetches the sources and applies the patches.
cmake_minimum_required(VERSION 3.20)
project(prusa_wasm C CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)
if(NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE Release)
endif()
set(SRC ${CMAKE_CURRENT_SOURCE_DIR}/../target/prusa CACHE PATH "Where get.sh put the sources")
get_filename_component(SRC ${SRC} ABSOLUTE)
set(P ${SRC}/src)
set(L ${P}/src/libslic3r)
set(U ${P}/bundled_deps)
set(D ${SRC}/dep)

include(${P}/version.inc)
configure_file(${L}/libslic3r_version.h.in ${CMAKE_CURRENT_BINARY_DIR}/gen/libslic3r_version.h)

# What libbgcode's own build would generate
foreach(part core binarize convert)
    string(TOUPPER ${part} name)
    file(CONFIGURE OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/gen/${part}/export.h CONTENT "#pragma once\n#define BGCODE_${name}_EXPORT\n#define BGCODE_${name}_NO_EXPORT\n")
endforeach()

add_compile_definitions(NDEBUG PRUSA_LITE USE_TBB TBB_HAS_GLOBAL_CONTROL TBB_USE_CAPTURED_EXCEPTION=0 CGAL_DISABLE_GMP CGAL_DISABLE_MPFR CGAL_NO_AUTOLINK
    BOOST_ALL_NO_LIB BOOST_FILESYSTEM_NO_CXX20_ATOMIC_REF BOOST_SYSTEM_USE_UTF8 BOOST_BIND_GLOBAL_PLACEHOLDERS UNICODE _UNICODE NOMINMAX)
add_compile_options(-fsigned-char -w -ffunction-sections)
if(NOT EMSCRIPTEN)
    add_link_options(-Wl,--gc-sections)
endif()
option(THREADS "Several cores, for WebAssembly" ON)
if(EMSCRIPTEN)
    # The original's numbers come from SSE2 code, sums of vectors above all, so this does the same steps.
    # A number too large for an int becomes the lowest one, as on x86, and not the nearest: PrusaSlicer has a few of those.
    # WebAssembly has no other rounding than to the nearest; the exact geometry then makes its intervals wider.
    add_compile_options(-msimd128 -msse2 -fwasm-exceptions -mno-nontrapping-fptoint -DCGAL_ALWAYS_ROUND_TO_NEAREST -DAS_GCC_ORDERS=2)
    # -O3 here would have Emscripten rename the imports, which its optimiser of that age crashes at with functions this large.
    add_link_options(-fwasm-exceptions -O2)
    if(THREADS)
        add_compile_options(-pthread)
        add_link_options(-pthread)
    else()
        # Emscripten has the names of threads all the same, and one core never makes any.
        add_compile_options(-DBOOST_HAS_THREADS -DBOOST_HAS_PTHREADS)
    endif()
endif()

# In front of everything: what stands in for TBB and Boost.Log
include_directories(BEFORE shim src)
include_directories(${CMAKE_CURRENT_BINARY_DIR}/gen ${P}/src ${L})
include_directories(SYSTEM ${D}/boost/inc ${D}/eigen ${D}/cereal/include ${D}/json/include ${D}/qhull/src ${D}/heatshrink/inc ${D}/zlib ${CMAKE_CURRENT_BINARY_DIR}/zlib
    ${D}/bgcode/src ${D}/bgcode/src/LibBGCode ${D}/nanosvg/inc
    ${U}/admesh ${U}/agg ${U}/ankerl ${U}/fast_float ${U}/glu-libtess/include ${U}/int128 ${U}/libigl ${U}/libnest2d/include ${U}/localesutils ${U}/miniz
    ${U}/prusa_fdm_mixer ${U}/qoi ${U}/semver ${U}/tcbspan ${U}/stb_image ${P}/src/libseqarrange/include ${D}/cgal/inc)
if(EMSCRIPTEN)
    include_directories(BEFORE shim/wasm)
endif()

file(GLOB LIBS ${D}/qhull/src/libqhull_r/*.c ${D}/qhull/src/libqhullcpp/*.cpp ${D}/zlib/*.c ${D}/heatshrink/heatshrink_*.c ${D}/expat/expat/lib/xml*.c
    ${D}/bgcode/src/LibBGCode/core/*.cpp ${D}/bgcode/src/LibBGCode/binarize/*.cpp ${D}/bgcode/src/LibBGCode/convert/*.cpp
    ${D}/boost/libs/filesystem/src/*.cpp ${D}/boost/libs/nowide/src/*.cpp
    ${D}/boost/libs/thread/src/pthread/thread.cpp ${D}/boost/libs/thread/src/pthread/once.cpp ${D}/boost/libs/thread/src/future.cpp ${D}/boost/libs/chrono/src/chrono.cpp
    ${U}/admesh/admesh/*.cpp ${U}/glu-libtess/src/*.c ${U}/localesutils/*.cpp ${U}/miniz/miniz.c ${U}/prusa_fdm_mixer/*.cpp ${U}/qoi/*.c ${U}/semver/semver.c
    shim/clipper/clipper_z.cpp)
list(FILTER LIBS EXCLUDE REGEX "(xmltok_|qt-qhull|usermem_r-cpp|priorityq-heap|/gz[a-z]*\\.c$)")
add_library(libs STATIC ${LIBS} shim/tbb.cpp)
target_compile_definitions(libs PRIVATE BOOST_FILESYSTEM_SOURCE BOOST_NOWIDE_SOURCE BOOST_THREAD_SOURCE BOOST_THREAD_BUILD_LIB=1 Z_HAVE_UNISTD_H "LibBGCode_VERSION=\"0.2.0\"")

file(GLOB CORE ${L}/*.cpp ${L}/Arachne/*.cpp ${L}/Arachne/*/*.cpp ${L}/Algorithm/*.cpp ${L}/Algorithm/*/*.cpp ${L}/Fill/*.cpp
    ${L}/Fill/Lightning/*.cpp ${L}/GCode/*.cpp ${L}/Geometry/*.cpp ${L}/Support/*.cpp ${L}/Feature/*/*.cpp ${L}/Format/STL.cpp ${L}/Format/OBJ.cpp ${L}/Format/objparser.cpp ${L}/Format/3mf.cpp
    ${L}/Utils/*.cpp)
# What only the window, resin printers or other file formats need
set(NOT "/(SLA[A-Za-z]*|Slices[A-Z][A-Za-z]*|OpenVDBUtils|Emboss|CutSurface|CutUtils|MeshBoolean|BlacklistedLibraryCheck|PNGReadWrite|Platform|NSVGUtils|Zipper|TryCatchSignalSEH|ExtrusionSimulator|Measure|QuadricEdgeCollapse|Triangulation|pchheader|GCodeSender|ArrangeHelper|FileReader|PostProcessor|DirectoriesUtils)\\.cpp$")
list(FILTER CORE EXCLUDE REGEX "${NOT}")
# What is in Rust as a whole: src/in_rust.cpp stands for these files. -DCOMPARE=ON has both and compares them.
option(COMPARE "Compares what the parts in Rust give with the C++ that they stand for" OFF)
file(GLOB LIGHTNING ${L}/Fill/FillLightning.cpp ${L}/Fill/Lightning/*.cpp)
file(GLOB BEAMS ${L}/Feature/Interlocking/*.cpp)
file(GLOB VORONOI ${L}/Geometry/Voronoi*.cpp)
file(GLOB_RECURSE ARACHNE ${L}/Arachne/*.cpp)
set(WALLS ${L}/PerimeterGenerator.cpp ${L}/Feature/FuzzySkin/FuzzySkin.cpp ${L}/Algorithm/LineSegmentation/LineSegmentation.cpp ${L}/Geometry/MedialAxis.cpp)
foreach(N ModelVisibility SeamAligned SeamChoice SeamGeometry SeamPainting SeamPerimeters SeamRandom SeamRear SeamShells)
    list(APPEND SEAMS ${L}/GCode/${N}.cpp)
endforeach()
set(IN_RUST ${L}/TriangleMeshSlicer.cpp ${L}/InfillAboveBridges.cpp ${L}/Algorithm/RegionExpansion.cpp ${L}/ElephantFootCompensation.cpp ${L}/ShortestPath.cpp
    ${L}/Fill/FillRectilinear.cpp ${L}/Fill/FillGyroid.cpp ${L}/Fill/FillHoneycomb.cpp ${L}/Fill/Fill3DHoneycomb.cpp ${L}/Fill/FillPlanePath.cpp ${L}/Fill/FillLine.cpp ${L}/Fill/FillConcentric.cpp ${L}/Fill/FillEnsuring.cpp ${L}/Fill/FillAdaptive.cpp
    ${LIGHTNING} ${ARACHNE} ${WALLS} ${L}/MultiMaterialSegmentation.cpp ${VORONOI} ${BEAMS} ${L}/GCode/GCodeProcessor.cpp ${L}/GCode/WipeTower.cpp ${L}/Brim.cpp
    ${L}/Support/SupportCommon.cpp ${L}/Support/TreeSupport.cpp ${L}/Support/TreeSupportCommon.cpp ${L}/Support/OrganicSupport.cpp ${L}/Support/TreeModelVolumes.cpp
    ${SEAMS} ${L}/ShortEdgeCollapse.cpp ${L}/TriangleSetSampling.cpp
    ${L}/GCode/Wipe.cpp ${L}/GCode/SmoothPath.cpp ${L}/GCode/ExtrusionOrder.cpp ${L}/GCode/SeamScarf.cpp ${L}/GCode/WipeTowerIntegration.cpp ${L}/GCode/ExtrusionProcessor.cpp ${L}/SupportSpotsGenerator.cpp)
# With COMPARE these are inside of what stands for them.
list(REMOVE_ITEM CORE ${L}/Support/SupportMaterial.cpp ${L}/GCode/CoolingBuffer.cpp ${L}/GCode/PressureEqualizer.cpp ${L}/GCode/SpiralVase.cpp ${L}/GCode/FindReplace.cpp ${L}/GCode/SeamPlacer.cpp
    ${L}/GCode/AvoidCrossingPerimeters.cpp ${L}/GCode/RetractWhenCrossingPerimeters.cpp ${L}/GCode/Travels.cpp ${L}/JumpPointSearch.cpp ${L}/GCode.cpp
    ${L}/GCode/ConflictChecker.cpp ${L}/ArrangeHelper.cpp)
if(COMPARE)
    add_compile_definitions(COMPARE)
    set_source_files_properties(${L}/TriangleMeshSlicer.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "slice_mesh=old_slice_mesh;slice_mesh_ex=old_slice_mesh_ex;slice_mesh_slabs=old_slice_mesh_slabs;project_mesh=old_project_mesh")
    set_source_files_properties(${L}/InfillAboveBridges.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "separate_infill_above_bridges=old_separate_infill_above_bridges")
    set_source_files_properties(${L}/ElephantFootCompensation.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "elephant_foot_compensation=old_elephant_foot_compensation")
    set(OLD "")
    foreach(N Rectilinear AlignedRectilinear Monotonic MonotonicLines Grid Triangles Stars Cubic SupportBase ZigZag Gyroid Honeycomb 3DHoneycomb PlanePath ArchimedeanChords HilbertCurve OctagramSpiral Line Concentric Ensuring)
        list(APPEND OLD "Fill${N}=OldFill${N}")
    endforeach()
    set_source_files_properties(${L}/Fill/FillRectilinear.cpp ${L}/Fill/FillGyroid.cpp ${L}/Fill/FillHoneycomb.cpp ${L}/Fill/Fill3DHoneycomb.cpp ${L}/Fill/FillPlanePath.cpp ${L}/Fill/FillLine.cpp ${L}/Fill/FillConcentric.cpp ${L}/Fill/FillEnsuring.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "${OLD};sample_grid_pattern=old_sample_grid_pattern;make_fill_lines=old_make_fill_lines;make_fill_polylines=old_make_fill_polylines")
    set_source_files_properties(${L}/Fill/FillAdaptive.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "FillAdaptive=OldFillAdaptive")
    set_source_files_properties(${LIGHTNING} PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "FillLightning=OldFillLightning")
    set_source_files_properties(${L}/MultiMaterialSegmentation.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "multi_material_segmentation_by_painting=old_multi_material_segmentation_by_painting;fuzzy_skin_segmentation_by_painting=old_fuzzy_skin_segmentation_by_painting")
    set_source_files_properties(${BEAMS} PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "InterlockingGenerator=OldInterlockingGenerator")
    set_source_files_properties(${L}/GCode/WipeTower.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "WipeTower=OldWipeTower;WipeTowerWriter=OldWipeTowerWriter")
    set_source_files_properties(${L}/Brim.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "make_brim=old_make_brim")
    set_source_files_properties(${L}/Support/TreeSupport.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "fff_tree_support_generate=old_fff_tree_support_generate;generate_interface_layers=seen_interface_layers;generate_raft_base=seen_raft_base")
    set_source_files_properties(${L}/PrintObject.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "estimate_curled_extrusions=old_estimate_curled_extrusions;calculate_overhanging_perimeters=old_calculate_overhanging_perimeters")
    list(REMOVE_ITEM CORE ${L}/GCode/GCodeProcessor.cpp)
    set_source_files_properties(src/estimate_old.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "GCodeProcessor=OldGCodeProcessor;GCodeProcessorResult=OldGCodeProcessorResult;EMoveType=OldEMoveType;PrintEstimatedStatistics=OldPrintEstimatedStatistics;ConflictResult=OldConflictResult")
    set_source_files_properties(${L}/PerimeterGenerator.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "thick_polyline_to_multi_path=old_thick_polyline_to_multi_path")
    set(OLD "")
    foreach(N chain_points chain_expolygons chain_extrusion_entities reorder_extrusion_entities chain_and_reorder_extrusion_entities chain_extrusion_references chain_extrusion_paths reorder_extrusion_paths
            chain_and_reorder_extrusion_paths chain_polylines chain_clipper_polynodes chain_print_object_instances chain_lines chain_layer_islands reorder_layer_islands chain_and_reorder_layer_islands)
        list(APPEND OLD "${N}=old_${N}")
    endforeach()
    set_source_files_properties(${L}/ShortestPath.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "${OLD}")
    set_source_files_properties(src/infill_in_rust.cpp src/cubes_in_rust.cpp src/lightning_in_rust.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON)
else()
    list(REMOVE_ITEM CORE ${IN_RUST} ${L}/PrintObjectSlice.cpp ${L}/Layer.cpp ${L}/LayerRegion.cpp ${L}/SurfaceCollection.cpp ${L}/Fill/Fill.cpp ${L}/Fill/FillBase.cpp ${L}/Support/SupportParameters.cpp
        ${L}/GCode/ToolOrdering.cpp ${L}/GCode/PrintExtents.cpp ${L}/GCode/LabelObjects.cpp ${L}/ExtrusionEntity.cpp ${L}/ExtrusionEntityCollection.cpp)
endif()
add_library(core STATIC ${CORE} src/gcode_in_rust.cpp src/estimate_in_rust.cpp src/export_in_rust.cpp src/process_in_rust.cpp)
if(COMPARE)
    # What stands for single functions of the C++, to compare those
    target_sources(core PRIVATE src/in_rust.cpp src/infill_in_rust.cpp src/cubes_in_rust.cpp src/lightning_in_rust.cpp src/paths_in_rust.cpp src/walls_in_rust.cpp src/painted_in_rust.cpp src/tower_in_rust.cpp src/brim_in_rust.cpp
        src/supports_in_rust.cpp src/seams_in_rust.cpp src/object_in_rust.cpp)
    # Those of ways are only called by the C++ that wrote G-code.
    target_sources(core PRIVATE src/clipper_old.cpp src/estimate_old.cpp src/ways_in_rust.cpp src/packed_in_rust.cpp)
    set_source_files_properties(src/clipper_old.cpp PROPERTIES SKIP_PRECOMPILE_HEADERS ON COMPILE_DEFINITIONS "OLD_CLIPPER=\"${P}/src/clipper/clipper.cpp\"")
endif()
target_precompile_headers(core PRIVATE "$<$<COMPILE_LANGUAGE:CXX>:${L}/pchheader.hpp>")

file(GLOB EXPAT ${D}/expat/expat/lib/xml*.c)
file(CONFIGURE OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/gen/expat_config.h CONTENT "#define XML_DTD 1\n#define XML_NS 1\n#define XML_GE 1\n#define XML_CONTEXT_BYTES 1024\n#define XML_POOR_ENTROPY 1\n#define BYTEORDER 1234\n")
set_source_files_properties(${L}/Format/3mf.cpp ${EXPAT} PROPERTIES INCLUDE_DIRECTORIES ${D}/expat/expat/lib)

find_package(Python3 REQUIRED COMPONENTS Interpreter)
add_custom_command(OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/gen/pages.inc ${CMAKE_CURRENT_BINARY_DIR}/gen/rules.inc DEPENDS pages.py
    COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/pages.py ${P}/src/slic3r/GUI ${CMAKE_CURRENT_BINARY_DIR}/gen)
add_library(own STATIC ${CMAKE_CURRENT_BINARY_DIR}/gen/pages.inc src/one.cpp src/setup.cpp src/tell.cpp src/paint.cpp src/slicer.cpp shim/left_out.cpp)
if(EMSCRIPTEN)
    add_custom_command(OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/gen/parts.inc DEPENDS libm/take.py
        COMMAND ${Python3_EXECUTABLE} ${CMAKE_CURRENT_SOURCE_DIR}/libm/take.py ${D}/glibc ${CMAKE_CURRENT_BINARY_DIR}/gen/parts.inc)
    target_sources(own PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/gen/parts.inc libm/glibc.cpp src/alloc.cpp)
    set_source_files_properties(src/alloc.cpp PROPERTIES COMPILE_OPTIONS "-fno-builtin")
    set_source_files_properties(libm/glibc.cpp PROPERTIES COMPILE_OPTIONS "-fno-builtin;-ffp-contract=off;-Wno-c++11-narrowing")
endif()
# The parts in Rust
set(CARGO ${CMAKE_COMMAND} -E env CARGO_TARGET_DIR=${CMAKE_CURRENT_BINARY_DIR}/rust)
set(CRATE --release --locked --manifest-path ${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml -p prusa-fast --lib)
if(EMSCRIPTEN)
    # The standard library has to be made for threads too.
    set(FEATURES +simd128,+bulk-memory,+mutable-globals,+sign-ext)
    if(THREADS)
        string(APPEND FEATURES ,+atomics)
    endif()
    set(FAST ${CMAKE_CURRENT_BINARY_DIR}/rust/wasm32-unknown-emscripten/release/libprusa_fast.a)
    set(CARGO ${CARGO} RUSTC_BOOTSTRAP=1 CARGO_PROFILE_RELEASE_PANIC=abort "RUSTFLAGS=-C target-feature=${FEATURES}" cargo rustc ${CRATE} --crate-type staticlib --target wasm32-unknown-emscripten
        -Zbuild-std=std,panic_abort)
else()
    set(FAST ${CMAKE_CURRENT_BINARY_DIR}/rust/release/libprusa_fast.a)
    set(CARGO ${CARGO} cargo rustc ${CRATE} --crate-type staticlib)
endif()
file(GLOB_RECURSE RUST CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/../crates/prusa-fast/src/*.rs ${CMAKE_CURRENT_SOURCE_DIR}/../crates/prusa-fast/src/*.json ${CMAKE_CURRENT_SOURCE_DIR}/../vendor/boostvoronoi/src/*.rs)
add_custom_command(OUTPUT ${FAST} DEPENDS ${RUST} ../crates/prusa-fast/Cargo.toml COMMAND ${CARGO} USES_TERMINAL)
add_custom_target(fast DEPENDS ${FAST})
add_dependencies(own fast)
target_link_libraries(own ${FAST})

find_package(Threads REQUIRED)
add_executable(prusa-cli src/cli.cpp src/pack.cpp)
target_link_libraries(prusa-cli own core own libs)
if(EMSCRIPTEN)
    # For tests: `node prusa-cli.js`, with the files of the computer
    target_link_options(prusa-cli PRIVATE -sNODERAWFS=1 -sALLOW_MEMORY_GROWTH=1 -sMAXIMUM_MEMORY=4GB -sINITIAL_MEMORY=256MB -sSTACK_SIZE=8MB -sDEFAULT_PTHREAD_STACK_SIZE=2MB
        -sPROXY_TO_PTHREAD=1 -sEXIT_RUNTIME=1 -sPTHREAD_POOL_SIZE=9 -sMALLOC=dlmalloc -sENVIRONMENT=node,worker --profiling-funcs)
    # For the page: prusa/web/glue.js goes in front of it, and that makes the memory and has the page make the threads.
    if(THREADS)
        set(NAME prusa)
        set(MORE -sIMPORTED_MEMORY=1 -sPTHREAD_POOL_SIZE=0 -sPTHREAD_POOL_SIZE_STRICT=0)
    else()
        set(NAME prusa_single)
    endif()
    add_executable(${NAME} src/wasm.cpp)
    target_link_libraries(${NAME} own core own libs)
    target_link_options(${NAME} PRIVATE --no-entry -sMODULARIZE=1 -sEXPORT_NAME=prusa_module -sENVIRONMENT=worker -sALLOW_MEMORY_GROWTH=1 -sMAXIMUM_MEMORY=4GB
        -sINITIAL_MEMORY=32MB -sSTACK_SIZE=8MB -sWASMFS=1 -sFILESYSTEM=1 -sMALLOC=dlmalloc -sEXPORTED_RUNTIME_METHODS=wasmMemory,stringToNewUTF8,UTF8ToString
        -sEXPORTED_FUNCTIONS=_malloc,_free -sINCOMING_MODULE_JS_API=instantiateWasm,wasmMemory,print,printErr,locateFile ${MORE})
else()
    target_link_libraries(prusa-cli Threads::Threads)
    if(COMPARE)
        add_executable(compare-shapes EXCLUDE_FROM_ALL test/shapes.cpp)
        target_link_libraries(compare-shapes own core own libs Threads::Threads)
        add_executable(compare-text EXCLUDE_FROM_ALL test/text.cpp)
        target_link_libraries(compare-text own core own libs Threads::Threads)
    endif()
endif()
