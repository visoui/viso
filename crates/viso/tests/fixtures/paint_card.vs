shader Glow {
    instance strength: F32
    texture picture: Texture2D<Vec4F32>
    sampler smooth: Sampler
    fragment () -> Vec4F32 {
        return sample(picture, smooth, uv) * strength
    }
}

component Card {
    view {
        Column {
            width: 200dp
            height: 100dp
            Text("hi") { paint: Glow { strength: 0.5 } }
        }
    }
}
