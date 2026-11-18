#version 450
layout(location = 0) in vec3 position;
layout(set = 0, binding = 0) uniform Camera {
    mat4 view_proj;
} camera;

out vec4 frag_color;

/* Lighting. */
float lambert(vec3 n, vec3 l) {
    return max(dot(n, l), 0.0);
}

void main() {
    gl_Position = camera.view_proj * vec4(position, 1.0);
    frag_color = vec4(vec3(lambert(normalize(position), vec3(0.0, 1.0, 0.0))), 1.0f);
}
