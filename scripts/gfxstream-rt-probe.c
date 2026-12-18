#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>
#include "gfxstream-rt-probe-shaders.h"

#define LOG(...) do { printf(__VA_ARGS__); printf("\n"); fflush(stdout); } while (0)

static uint32_t find_mem(VkPhysicalDevice phys, uint32_t bits, VkMemoryPropertyFlags props) {
    VkPhysicalDeviceMemoryProperties mp;
    vkGetPhysicalDeviceMemoryProperties(phys, &mp);
    for (uint32_t i = 0; i < mp.memoryTypeCount; i++) {
        if ((bits & (1u << i)) && (mp.memoryTypes[i].propertyFlags & props) == props) return i;
    }
    return 0;
}

static int mk_buf(VkDevice dev, VkPhysicalDevice phys, VkDeviceSize size, VkBufferUsageFlags usage,
                  VkMemoryPropertyFlags props, VkBuffer* buf, VkDeviceMemory* mem, void** mapped) {
    VkBufferCreateInfo bi = { .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = size, .usage = usage, .sharingMode = VK_SHARING_MODE_EXCLUSIVE };
    VkResult r = vkCreateBuffer(dev, &bi, NULL, buf);
    if (r != VK_SUCCESS) { LOG("CreateBuffer failed %d", r); return 0; }
    VkMemoryRequirements req; vkGetBufferMemoryRequirements(dev, *buf, &req);
    VkMemoryAllocateFlagsInfo afi = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO, .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT };
    VkMemoryAllocateInfo ai = { .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .pNext = &afi, .allocationSize = req.size, .memoryTypeIndex = find_mem(phys, req.memoryTypeBits, props) };
    r = vkAllocateMemory(dev, &ai, NULL, mem);
    if (r != VK_SUCCESS) { LOG("AllocateMemory failed %d", r); return 0; }
    r = vkBindBufferMemory(dev, *buf, *mem, 0);
    if (r != VK_SUCCESS) { LOG("BindBufferMemory failed %d", r); return 0; }
    if (mapped) {
        r = vkMapMemory(dev, *mem, 0, VK_WHOLE_SIZE, 0, mapped);
        if (r != VK_SUCCESS) { LOG("MapMemory failed %d", r); return 0; }
    }
    return 1;
}

static int submit_and_wait(VkDevice dev, VkQueue q, VkCommandBuffer cmd, VkFence fence) {
    VkSubmitInfo si = { .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd };
    VkResult r = vkResetFences(dev, 1, &fence); if (r) { LOG("ResetFences=%d", r); return 0; }
    r = vkQueueSubmit(q, 1, &si, fence); if (r) { LOG("QueueSubmit=%d", r); return 0; }
    r = vkWaitForFences(dev, 1, &fence, VK_TRUE, 10000000000ULL); if (r) { LOG("WaitForFences=%d", r); return 0; }
    return 1;
}

int main(int argc, char** argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    int do_compute = 1, do_trace = 1;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--compute-only")) do_trace = 0;
        if (!strcmp(argv[i], "--trace-only")) do_compute = 0;
    }
    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .pApplicationName = "rt exec probe", .apiVersion = VK_API_VERSION_1_3 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    VkInstance instance = VK_NULL_HANDLE;
    VkResult r = vkCreateInstance(&ici, NULL, &instance);
    if (r) { LOG("CreateInstance=%d", r); return 1; }
    uint32_t count = 1; VkPhysicalDevice phys = VK_NULL_HANDLE;
    vkEnumeratePhysicalDevices(instance, &count, &phys);
    VkPhysicalDeviceAccelerationStructureFeaturesKHR asf = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ACCELERATION_STRUCTURE_FEATURES_KHR };
    VkPhysicalDeviceRayQueryFeaturesKHR rqf = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_QUERY_FEATURES_KHR };
    VkPhysicalDeviceRayTracingPipelineFeaturesKHR rtf = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_FEATURES_KHR };
    VkPhysicalDeviceBufferDeviceAddressFeatures bdaf = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES };
    VkPhysicalDeviceDescriptorIndexingFeatures dif = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES };
    asf.pNext = &rqf; rqf.pNext = &rtf; rtf.pNext = &bdaf; bdaf.pNext = &dif;
    VkPhysicalDeviceFeatures2 f2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &asf };
    vkGetPhysicalDeviceFeatures2(phys, &f2);
    if (!asf.accelerationStructure || !rqf.rayQuery || !rtf.rayTracingPipeline || !bdaf.bufferDeviceAddress) { LOG("RT features missing"); return 1; }
    const char* wanted[] = {
        "VK_KHR_acceleration_structure", "VK_KHR_deferred_host_operations", "VK_KHR_ray_query",
        "VK_KHR_ray_tracing_pipeline", "VK_KHR_pipeline_library", "VK_KHR_buffer_device_address",
        "VK_EXT_descriptor_indexing", "VK_KHR_spirv_1_4", "VK_KHR_shader_float_controls",
        "VK_KHR_ray_tracing_maintenance1", "VK_KHR_ray_tracing_position_fetch",
    };
    uint32_t ec = 0; vkEnumerateDeviceExtensionProperties(phys, NULL, &ec, NULL);
    VkExtensionProperties* exts = calloc(ec, sizeof(*exts));
    vkEnumerateDeviceExtensionProperties(phys, NULL, &ec, exts);
    const char* use_exts[16]; uint32_t ue = 0;
    for (size_t i = 0; i < sizeof(wanted)/sizeof(wanted[0]); i++) {
        for (uint32_t j = 0; j < ec; j++) if (!strcmp(exts[j].extensionName, wanted[i])) { use_exts[ue++] = wanted[i]; break; }
    }
    float prio = 1.0f;
    VkDeviceQueueCreateInfo qci = { .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO, .queueFamilyIndex = 0, .queueCount = 1, .pQueuePriorities = &prio };
    VkPhysicalDeviceFeatures base = { .samplerAnisotropy = f2.features.samplerAnisotropy };
    VkDeviceCreateInfo dci = { .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .pNext = &asf, .queueCreateInfoCount = 1, .pQueueCreateInfos = &qci, .enabledExtensionCount = ue, .ppEnabledExtensionNames = use_exts, .pEnabledFeatures = &base };
    VkDevice dev = VK_NULL_HANDLE;
    r = vkCreateDevice(phys, &dci, NULL, &dev); if (r) { LOG("CreateDevice=%d", r); return 1; }
    LOG("device created");
    #define GETDEV(name) PFN_##name p_##name = (PFN_##name)vkGetDeviceProcAddr(dev, #name); if (!p_##name) { LOG("missing %s", #name); return 1; }
    GETDEV(vkGetBufferDeviceAddress);
    GETDEV(vkGetAccelerationStructureBuildSizesKHR);
    GETDEV(vkCreateAccelerationStructureKHR);
    GETDEV(vkGetAccelerationStructureDeviceAddressKHR);
    GETDEV(vkCmdBuildAccelerationStructuresKHR);
    GETDEV(vkCreateRayTracingPipelinesKHR);
    GETDEV(vkGetRayTracingShaderGroupHandlesKHR);
    GETDEV(vkCmdTraceRaysKHR);
    VkQueue queue; vkGetDeviceQueue(dev, 0, 0, &queue);
    VkCommandPoolCreateInfo cpci = { .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT, .queueFamilyIndex = 0 };
    VkCommandPool pool; r = vkCreateCommandPool(dev, &cpci, NULL, &pool); if (r) { LOG("CreateCommandPool=%d", r); return 1; }
    VkCommandBufferAllocateInfo cbai = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1 };
    VkCommandBuffer cmd; r = vkAllocateCommandBuffers(dev, &cbai, &cmd); if (r) { LOG("AllocateCommandBuffers=%d", r); return 1; }
    VkFenceCreateInfo fci = { .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO };
    VkFence fence; r = vkCreateFence(dev, &fci, NULL, &fence); if (r) { LOG("CreateFence=%d", r); return 1; }
    // Build BLAS/TLAS
    float verts[9] = { 0,0,0, 1,0,0, 0,1,0 };
    VkBuffer vbuf; VkDeviceMemory vmem; void* vmap;
    if (!mk_buf(dev, phys, sizeof(verts), VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &vbuf, &vmem, &vmap)) return 1;
    memcpy(vmap, verts, sizeof(verts));
    VkBufferDeviceAddressInfo vbdi = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = vbuf };
    VkDeviceAddress vaddr = p_vkGetBufferDeviceAddress(dev, &vbdi);
    VkAccelerationStructureGeometryTrianglesDataKHR tri = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_TRIANGLES_DATA_KHR, .vertexFormat = VK_FORMAT_R32G32B32_SFLOAT, .vertexData = { .deviceAddress = vaddr }, .vertexStride = 12, .maxVertex = 2, .indexType = VK_INDEX_TYPE_NONE_KHR };
    VkAccelerationStructureGeometryKHR geom = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR, .geometryType = VK_GEOMETRY_TYPE_TRIANGLES_KHR, .geometry = { .triangles = tri }, .flags = VK_GEOMETRY_OPAQUE_BIT_KHR };
    uint32_t maxp = 1;
    VkAccelerationStructureBuildGeometryInfoKHR bi = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR, .type = VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR, .flags = VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR, .mode = VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR, .geometryCount = 1, .pGeometries = &geom };
    VkAccelerationStructureBuildSizesInfoKHR bsizes = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR };
    p_vkGetAccelerationStructureBuildSizesKHR(dev, VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR, &bi, &maxp, &bsizes);
    VkBuffer asb; VkDeviceMemory asm_;
    if (!mk_buf(dev, phys, bsizes.accelerationStructureSize, VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &asb, &asm_, NULL)) return 1;
    VkAccelerationStructureCreateInfoKHR aci = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR, .buffer = asb, .offset = 0, .size = bsizes.accelerationStructureSize, .type = VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR };
    VkAccelerationStructureKHR blas = VK_NULL_HANDLE;
    r = p_vkCreateAccelerationStructureKHR(dev, &aci, NULL, &blas); if (r) { LOG("CreateAS BLAS=%d", r); return 1; }
    VkBuffer sb; VkDeviceMemory sm;
    if (!mk_buf(dev, phys, bsizes.buildScratchSize, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &sb, &sm, NULL)) return 1;
    VkBufferDeviceAddressInfo sbdi = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = sb };
    bi.dstAccelerationStructure = blas; bi.scratchData.deviceAddress = p_vkGetBufferDeviceAddress(dev, &sbdi);
    VkAccelerationStructureDeviceAddressInfoKHR aadi = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_DEVICE_ADDRESS_INFO_KHR, .accelerationStructure = blas };
    VkDeviceAddress blas_addr = p_vkGetAccelerationStructureDeviceAddressKHR(dev, &aadi);
    VkAccelerationStructureBuildRangeInfoKHR range = { .primitiveCount = 1 };
    const VkAccelerationStructureBuildRangeInfoKHR* ranges[1] = { &range };
    VkCommandBufferBeginInfo cbbi = { .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO, .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT };
    vkBeginCommandBuffer(cmd, &cbbi);
    p_vkCmdBuildAccelerationStructuresKHR(cmd, 1, &bi, ranges);
    vkEndCommandBuffer(cmd);
    if (!submit_and_wait(dev, queue, cmd, fence)) { LOG("BLAS submit failed"); return 1; }
    LOG("BLAS built");
    VkAccelerationStructureGeometryInstancesDataKHR instdata = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_INSTANCES_DATA_KHR, .arrayOfPointers = VK_FALSE };
    VkAccelerationStructureGeometryKHR tgeom = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_GEOMETRY_KHR, .geometryType = VK_GEOMETRY_TYPE_INSTANCES_KHR, .geometry = { .instances = instdata }, .flags = VK_GEOMETRY_OPAQUE_BIT_KHR };
    VkAccelerationStructureBuildGeometryInfoKHR tbi = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_GEOMETRY_INFO_KHR, .type = VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR, .flags = VK_BUILD_ACCELERATION_STRUCTURE_PREFER_FAST_TRACE_BIT_KHR, .mode = VK_BUILD_ACCELERATION_STRUCTURE_MODE_BUILD_KHR, .geometryCount = 1, .pGeometries = &tgeom };
    uint32_t tmax = 1;
    VkAccelerationStructureBuildSizesInfoKHR tsizes = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_BUILD_SIZES_INFO_KHR };
    p_vkGetAccelerationStructureBuildSizesKHR(dev, VK_ACCELERATION_STRUCTURE_BUILD_TYPE_DEVICE_KHR, &tbi, &tmax, &tsizes);
    VkBuffer ib; VkDeviceMemory im; void* imap;
    if (!mk_buf(dev, phys, sizeof(VkAccelerationStructureInstanceKHR), VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_BUILD_INPUT_READ_ONLY_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &ib, &im, &imap)) return 1;
    VkAccelerationStructureInstanceKHR inst; memset(&inst, 0, sizeof(inst));
    inst.transform.matrix[0][0] = 1.0f; inst.transform.matrix[1][1] = 1.0f; inst.transform.matrix[2][2] = 1.0f;
    inst.mask = 0xff; inst.flags = VK_GEOMETRY_INSTANCE_TRIANGLE_FACING_CULL_DISABLE_BIT_KHR; inst.accelerationStructureReference = blas_addr;
    memcpy(imap, &inst, sizeof(inst));
    VkBufferDeviceAddressInfo ibdi = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = ib };
    tgeom.geometry.instances.data.deviceAddress = p_vkGetBufferDeviceAddress(dev, &ibdi);
    VkBuffer tasb; VkDeviceMemory tasm_;
    if (!mk_buf(dev, phys, tsizes.accelerationStructureSize, VK_BUFFER_USAGE_ACCELERATION_STRUCTURE_STORAGE_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, &tasb, &tasm_, NULL)) return 1;
    VkAccelerationStructureCreateInfoKHR taci = { .sType = VK_STRUCTURE_TYPE_ACCELERATION_STRUCTURE_CREATE_INFO_KHR, .buffer = tasb, .offset = 0, .size = tsizes.accelerationStructureSize, .type = VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR };
    VkAccelerationStructureKHR tlas = VK_NULL_HANDLE;
    r = p_vkCreateAccelerationStructureKHR(dev, &taci, NULL, &tlas); if (r) { LOG("CreateAS TLAS=%d", r); return 1; }
    VkBuffer tsb; VkDeviceMemory tsm;
    if (!mk_buf(dev, phys, tsizes.buildScratchSize, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &tsb, &tsm, NULL)) return 1;
    VkBufferDeviceAddressInfo tsdi = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = tsb };
    tbi.dstAccelerationStructure = tlas; tbi.scratchData.deviceAddress = p_vkGetBufferDeviceAddress(dev, &tsdi);
    vkResetCommandBuffer(cmd, 0); vkBeginCommandBuffer(cmd, &cbbi);
    p_vkCmdBuildAccelerationStructuresKHR(cmd, 1, &tbi, ranges);
    vkEndCommandBuffer(cmd);
    if (!submit_and_wait(dev, queue, cmd, fence)) { LOG("TLAS submit failed"); return 1; }
    LOG("TLAS built");
    // Output buffer
    VkBuffer ob; VkDeviceMemory om; void* omap;
    if (!mk_buf(dev, phys, 256, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &ob, &om, &omap)) return 1;
    VkDescriptorSetLayoutBinding binds[2] = {
        { .binding = 0, .descriptorType = VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR, .descriptorCount = 1,
          .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT | VK_SHADER_STAGE_RAYGEN_BIT_KHR | VK_SHADER_STAGE_MISS_BIT_KHR | VK_SHADER_STAGE_CLOSEST_HIT_BIT_KHR },
        { .binding = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
          .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT | VK_SHADER_STAGE_RAYGEN_BIT_KHR },
    };
    VkDescriptorSetLayoutCreateInfo dslci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 2, .pBindings = binds };
    VkDescriptorSetLayout dsl; r = vkCreateDescriptorSetLayout(dev, &dslci, NULL, &dsl); if (r) { LOG("CreateDSL=%d", r); return 1; }
    VkPipelineLayoutCreateInfo plci = { .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO, .setLayoutCount = 1, .pSetLayouts = &dsl };
    VkPipelineLayout pl; r = vkCreatePipelineLayout(dev, &plci, NULL, &pl); if (r) { LOG("CreatePipelineLayout=%d", r); return 1; }
    VkDescriptorPoolSize psizes[2] = {
        { .type = VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR, .descriptorCount = 2 },
        { .type = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 2 },
    };
    VkDescriptorPoolCreateInfo dpci = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 2, .poolSizeCount = 2, .pPoolSizes = psizes };
    VkDescriptorPool dp; r = vkCreateDescriptorPool(dev, &dpci, NULL, &dp); if (r) { LOG("CreateDescriptorPool=%d", r); return 1; }
    VkDescriptorSetAllocateInfo dsai = { .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = dp, .descriptorSetCount = 1, .pSetLayouts = &dsl };
    VkDescriptorSet ds; r = vkAllocateDescriptorSets(dev, &dsai, &ds); if (r) { LOG("AllocateDescriptorSets=%d", r); return 1; }
    VkWriteDescriptorSetAccelerationStructureKHR aswi = { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR, .accelerationStructureCount = 1, .pAccelerationStructures = &tlas };
    VkDescriptorBufferInfo dbi = { .buffer = ob, .offset = 0, .range = 256 };
    VkWriteDescriptorSet writes[2] = {
        { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .pNext = &aswi, .dstSet = ds, .dstBinding = 0, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR },
        { .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = ds, .dstBinding = 1, .descriptorCount = 1, .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .pBufferInfo = &dbi },
    };
    LOG("calling vkUpdateDescriptorSets (AS descriptor)");
    vkUpdateDescriptorSets(dev, 2, writes, 0, NULL);
    LOG("vkUpdateDescriptorSets returned");
    if (do_compute) {
        LOG("creating ray query compute pipeline");
        VkShaderModuleCreateInfo smci = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = spv_rt_query_comp_len, .pCode = (const uint32_t*)spv_rt_query_comp };
        VkShaderModule sm = VK_NULL_HANDLE;
        r = vkCreateShaderModule(dev, &smci, NULL, &sm); if (r) { LOG("CreateShaderModule compute=%d", r); return 1; }
        VkComputePipelineCreateInfo cp = { .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
            .stage = { .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO, .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = sm, .pName = "main" }, .layout = pl };
        VkPipeline cpipe = VK_NULL_HANDLE;
        r = vkCreateComputePipelines(dev, VK_NULL_HANDLE, 1, &cp, NULL, &cpipe); LOG("vkCreateComputePipelines=%d pipe=%p", r, (void*)cpipe);
        if (r == VK_SUCCESS) {
            memset(omap, 0, 16);
            vkResetCommandBuffer(cmd, 0); vkBeginCommandBuffer(cmd, &cbbi);
            vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, cpipe);
            vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pl, 0, 1, &ds, 0, NULL);
            vkCmdDispatch(cmd, 1, 1, 1);
            vkEndCommandBuffer(cmd);
            LOG("submitting ray query compute dispatch");
            if (submit_and_wait(dev, queue, cmd, fence)) {
                float* out = (float*)omap;
                LOG("RAY_QUERY_RESULT %.1f %.1f %.1f %.1f", out[0], out[1], out[2], out[3]);
            } else { LOG("ray query dispatch wait failed"); }
        }
    }
    if (do_trace) {
        LOG("creating ray tracing pipeline");
        VkShaderModule mods[3] = { VK_NULL_HANDLE, VK_NULL_HANDLE, VK_NULL_HANDLE };
        const unsigned char* codes[3] = { spv_rt_rgen_rgen, spv_rt_rmiss_rmiss, spv_rt_rchit_rchit };
        const unsigned int lens[3] = { spv_rt_rgen_rgen_len, spv_rt_rmiss_rmiss_len, spv_rt_rchit_rchit_len };
        VkShaderStageFlagBits stages_bits[3] = { VK_SHADER_STAGE_RAYGEN_BIT_KHR, VK_SHADER_STAGE_MISS_BIT_KHR, VK_SHADER_STAGE_CLOSEST_HIT_BIT_KHR };
        for (int i = 0; i < 3; i++) {
            VkShaderModuleCreateInfo si = { .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = lens[i], .pCode = (const uint32_t*)codes[i] };
            r = vkCreateShaderModule(dev, &si, NULL, &mods[i]); if (r) { LOG("CreateShaderModule RT %d=%d", i, r); return 1; }
        }
        VkPipelineShaderStageCreateInfo stages[3];
        memset(stages, 0, sizeof(stages));
        for (int i = 0; i < 3; i++) {
            stages[i].sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO;
            stages[i].stage = stages_bits[i]; stages[i].module = mods[i]; stages[i].pName = "main";
        }
        VkRayTracingShaderGroupCreateInfoKHR groups[3];
        memset(groups, 0, sizeof(groups));
        for (int i = 0; i < 3; i++) {
            groups[i].sType = VK_STRUCTURE_TYPE_RAY_TRACING_SHADER_GROUP_CREATE_INFO_KHR;
            groups[i].generalShader = VK_SHADER_UNUSED_KHR;
            groups[i].closestHitShader = VK_SHADER_UNUSED_KHR;
            groups[i].anyHitShader = VK_SHADER_UNUSED_KHR;
            groups[i].intersectionShader = VK_SHADER_UNUSED_KHR;
        }
        groups[0].type = VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR; groups[0].generalShader = 0;
        groups[1].type = VK_RAY_TRACING_SHADER_GROUP_TYPE_GENERAL_KHR; groups[1].generalShader = 1;
        groups[2].type = VK_RAY_TRACING_SHADER_GROUP_TYPE_TRIANGLES_HIT_GROUP_KHR; groups[2].closestHitShader = 2;
        VkRayTracingPipelineCreateInfoKHR rtpci = { .sType = VK_STRUCTURE_TYPE_RAY_TRACING_PIPELINE_CREATE_INFO_KHR,
            .stageCount = 3, .pStages = stages, .groupCount = 3, .pGroups = groups,
            .maxPipelineRayRecursionDepth = 1, .layout = pl };
        VkPipeline rtpipe = VK_NULL_HANDLE;
        LOG("calling vkCreateRayTracingPipelinesKHR");
        r = p_vkCreateRayTracingPipelinesKHR(dev, VK_NULL_HANDLE, VK_NULL_HANDLE, 1, &rtpci, NULL, &rtpipe);
        LOG("vkCreateRayTracingPipelinesKHR=%d pipe=%p", r, (void*)rtpipe);
        if (r == VK_SUCCESS) {
            VkPhysicalDeviceRayTracingPipelinePropertiesKHR rtp = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_RAY_TRACING_PIPELINE_PROPERTIES_KHR };
            VkPhysicalDeviceProperties2 p2 = { .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &rtp };
            vkGetPhysicalDeviceProperties2(phys, &p2);
            uint32_t hs = rtp.shaderGroupHandleSize, ha = rtp.shaderGroupHandleAlignment, ba = rtp.shaderGroupBaseAlignment;
            LOG("SBT handleSize=%u handleAlign=%u baseAlign=%u", hs, ha, ba);
            uint32_t groupCount = 3;
            unsigned char handles[3 * 128];
            memset(handles, 0, sizeof(handles));
            LOG("calling vkGetRayTracingShaderGroupHandlesKHR");
            r = p_vkGetRayTracingShaderGroupHandlesKHR(dev, rtpipe, 0, groupCount, groupCount * hs, handles);
            LOG("vkGetRayTracingShaderGroupHandlesKHR=%d h0=%02x%02x%02x%02x h1=%02x%02x%02x%02x h2=%02x%02x%02x%02x", r,
                handles[0], handles[1], handles[2], handles[3], handles[hs], handles[hs+1], handles[hs+2], handles[hs+3],
                handles[2*hs], handles[2*hs+1], handles[2*hs+2], handles[2*hs+3]);
            if (r == VK_SUCCESS) {
                VkDeviceSize sbtSize = (VkDeviceSize)ba * 3;
                VkBuffer sbtb; VkDeviceMemory sbtm; void* sbtmap;
                if (!mk_buf(dev, phys, sbtSize, VK_BUFFER_USAGE_SHADER_BINDING_TABLE_BIT_KHR | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT, &sbtb, &sbtm, &sbtmap)) return 1;
                memset(sbtmap, 0, sbtSize);
                for (uint32_t i = 0; i < 3; i++) memcpy((unsigned char*)sbtmap + i * ba, handles + i * hs, hs);
                VkBufferDeviceAddressInfo sbtbdai = { .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO, .buffer = sbtb };
                VkDeviceAddress sbtAddr = p_vkGetBufferDeviceAddress(dev, &sbtbdai);
                LOG("sbtAddr=0x%llx align64=%d", (unsigned long long)sbtAddr, (int)((sbtAddr % ba) == 0));
                VkStridedDeviceAddressRegionKHR raygen = { .deviceAddress = sbtAddr, .stride = ba, .size = ba };
                VkStridedDeviceAddressRegionKHR miss = { .deviceAddress = sbtAddr + ba, .stride = ba, .size = ba };
                VkStridedDeviceAddressRegionKHR hit = { .deviceAddress = sbtAddr + 2 * ba, .stride = ba, .size = ba };
                VkStridedDeviceAddressRegionKHR callable = { 0, 0, 0 };
                memset(omap, 0, 16);
                vkResetCommandBuffer(cmd, 0); vkBeginCommandBuffer(cmd, &cbbi);
                vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, rtpipe);
                vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR, pl, 0, 1, &ds, 0, NULL);
                LOG("calling vkCmdTraceRaysKHR");
                p_vkCmdTraceRaysKHR(cmd, &raygen, &miss, &hit, &callable, 1, 1, 1);
                LOG("vkCmdTraceRaysKHR returned");
                vkEndCommandBuffer(cmd);
                LOG("submitting trace rays");
                if (submit_and_wait(dev, queue, cmd, fence)) {
                    float* out = (float*)omap;
                    LOG("TRACE_RAYS_RESULT %.1f %.1f %.1f %.1f", out[0], out[1], out[2], out[3]);
                } else { LOG("trace rays wait failed"); }
            }
        }
    }
    LOG("EXEC_PROBE_DONE");
    return 0;
}
