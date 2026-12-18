#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

static void expect_result(const char *operation, VkResult actual, VkResult expected) {
    if (actual != expected) {
        fprintf(stderr, "%s returned %d, expected %d\n", operation, (int)actual, (int)expected);
        exit(EXIT_FAILURE);
    }
}

static void check_device_address_buffer(VkPhysicalDevice physical_device, VkDevice device) {
    const VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO,
        .size = 1024 * 1024,
        .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT |
                 VK_BUFFER_USAGE_VERTEX_BUFFER_BIT | VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT,
    };
    VkBuffer buffer;
    expect_result("vkCreateBuffer", vkCreateBuffer(device, &buffer_info, NULL, &buffer), VK_SUCCESS);

    VkMemoryRequirements requirements;
    VkPhysicalDeviceMemoryProperties properties;
    vkGetBufferMemoryRequirements(device, buffer, &requirements);
    vkGetPhysicalDeviceMemoryProperties(physical_device, &properties);
    const VkMemoryPropertyFlags required_flags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT |
                                                 VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                                 VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t memory_type = 0;
    for (; memory_type < properties.memoryTypeCount; ++memory_type) {
        const VkMemoryPropertyFlags flags = properties.memoryTypes[memory_type].propertyFlags;
        if ((requirements.memoryTypeBits & (1u << memory_type)) &&
            (flags & required_flags) == required_flags) {
            break;
        }
    }
    if (memory_type == properties.memoryTypeCount) {
        fprintf(stderr, "No mappable device-local memory for address buffer (mask %#x)\n",
                requirements.memoryTypeBits);
        exit(EXIT_FAILURE);
    }

    const VkMemoryAllocateFlagsInfo flags_info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_FLAGS_INFO,
        .flags = VK_MEMORY_ALLOCATE_DEVICE_ADDRESS_BIT,
    };
    const VkMemoryAllocateInfo allocation_info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = &flags_info,
        .allocationSize = requirements.size,
        .memoryTypeIndex = memory_type,
    };
    VkDeviceMemory memory;
    expect_result("vkAllocateMemory", vkAllocateMemory(device, &allocation_info, NULL, &memory),
                  VK_SUCCESS);
    expect_result("vkBindBufferMemory", vkBindBufferMemory(device, buffer, memory, 0), VK_SUCCESS);

    const VkBufferDeviceAddressInfo address_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_DEVICE_ADDRESS_INFO,
        .buffer = buffer,
    };
    PFN_vkGetBufferDeviceAddress get_buffer_address =
        (PFN_vkGetBufferDeviceAddress)vkGetDeviceProcAddr(device, "vkGetBufferDeviceAddress");
    if (!get_buffer_address || get_buffer_address(device, &address_info) == 0) {
        fputs("Vulkan did not provide a valid device address\n", stderr);
        exit(EXIT_FAILURE);
    }
    void *mapped = NULL;
    expect_result("vkMapMemory", vkMapMemory(device, memory, 0, VK_WHOLE_SIZE, 0, &mapped),
                  VK_SUCCESS);
    memset(mapped, 0, buffer_info.size);
    vkUnmapMemory(device, memory);
    vkDestroyBuffer(device, buffer, NULL);
    vkFreeMemory(device, memory, NULL);
    printf("Mapped an address buffer in device-local memory (type %u, mask %#x).\n",
           memory_type, requirements.memoryTypeBits);
}

int main(int argc, char **argv) {
    const int test_device_address = argc == 2 && strcmp(argv[1], "--device-address") == 0;
    if (argc != 1 && !test_device_address) {
        fprintf(stderr, "Usage: %s [--device-address]\n", argv[0]);
        return EXIT_FAILURE;
    }
    const VkApplicationInfo app_info = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .apiVersion = test_device_address ? VK_API_VERSION_1_2 : VK_API_VERSION_1_0,
    };
    const VkInstanceCreateInfo instance_info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &app_info,
    };
    VkInstance instance;
    expect_result("vkCreateInstance", vkCreateInstance(&instance_info, NULL, &instance), VK_SUCCESS);

    uint32_t device_count = 1;
    VkPhysicalDevice physical_device;
    VkResult result = vkEnumeratePhysicalDevices(instance, &device_count, &physical_device);
    if (device_count == 0 || (result != VK_SUCCESS && result != VK_INCOMPLETE)) {
        fprintf(stderr, "Vulkan device enumeration returned %d (%u devices)\n", (int)result,
                device_count);
        return EXIT_FAILURE;
    }

    uint32_t family_count = 0;
    vkGetPhysicalDeviceQueueFamilyProperties(physical_device, &family_count, NULL);
    VkQueueFamilyProperties *families = calloc(family_count, sizeof(*families));
    if (families == NULL) {
        fputs("Could not allocate queue family properties\n", stderr);
        return EXIT_FAILURE;
    }
    vkGetPhysicalDeviceQueueFamilyProperties(physical_device, &family_count, families);
    uint32_t family = 0;
    while (family < family_count && !(families[family].queueFlags & VK_QUEUE_GRAPHICS_BIT)) {
        ++family;
    }
    free(families);
    if (family == family_count) {
        fputs("No graphics queue found\n", stderr);
        return EXIT_FAILURE;
    }

    const float priority = 1.0f;
    const VkDeviceQueueCreateInfo queue_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = family,
        .queueCount = 1,
        .pQueuePriorities = &priority,
    };
    const VkPhysicalDeviceBufferDeviceAddressFeatures address_features = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_BUFFER_DEVICE_ADDRESS_FEATURES,
        .bufferDeviceAddress = VK_TRUE,
    };
    const VkDeviceCreateInfo device_info = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .pNext = test_device_address ? &address_features : NULL,
        .queueCreateInfoCount = 1,
        .pQueueCreateInfos = &queue_info,
    };
    VkDevice device;
    expect_result("vkCreateDevice", vkCreateDevice(physical_device, &device_info, NULL, &device),
                  VK_SUCCESS);
    if (test_device_address) {
        check_device_address_buffer(physical_device, device);
        vkDestroyDevice(device, NULL);
        vkDestroyInstance(instance, NULL);
        return EXIT_SUCCESS;
    }

    const VkCommandPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
        .queueFamilyIndex = family,
    };
    const VkFenceCreateInfo fence_info = {
        .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
        .flags = VK_FENCE_CREATE_SIGNALED_BIT,
    };
    VkCommandPool pool;
    VkFence fence;
    expect_result("vkCreateCommandPool", vkCreateCommandPool(device, &pool_info, NULL, &pool),
                  VK_SUCCESS);
    expect_result("vkCreateFence", vkCreateFence(device, &fence_info, NULL, &fence), VK_SUCCESS);
    expect_result("vkGetFenceStatus (before reset)", vkGetFenceStatus(device, fence), VK_SUCCESS);

    expect_result("vkResetFences", vkResetFences(device, 1, &fence), VK_SUCCESS);
    expect_result("vkGetFenceStatus (after reset)", vkGetFenceStatus(device, fence), VK_NOT_READY);

    expect_result("vkResetCommandPool", vkResetCommandPool(device, pool, 0), VK_SUCCESS);
    expect_result("vkGetFenceStatus (after pool reset)", vkGetFenceStatus(device, fence),
                  VK_NOT_READY);

    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, pool, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    puts("Vulkan replies stayed aligned after fence and command pool resets.");
    return EXIT_SUCCESS;
}
