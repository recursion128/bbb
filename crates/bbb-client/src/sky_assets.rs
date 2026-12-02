use std::collections::HashMap;

use anyhow::{Context, Result};
use bbb_client_assets::{PackRoots, ResourceLocation, SpriteImage};
use bbb_client_render::{
    CelestialTextureImage, CelestialTextureKind, CloudTextureImage, StandaloneTextureSampling,
    WeatherTextureImage, WeatherTextureKind, WEATHER_RAIN_TEXTURE_PATH, WEATHER_SNOW_TEXTURE_PATH,
    WORLD_BORDER_FORCEFIELD_TEXTURE_PATH,
};

const END_SKY_TEXTURE: &str = "textures/environment/end_sky.png";
const CLOUD_TEXTURE: &str = "textures/environment/clouds.png";
const CELESTIALS_ATLAS_NAME: &str = "celestials";
const CELESTIALS_ATLAS_DEFINITION: &str = "atlases/celestials.json";
const MISSING_TEXTURE_SPRITE_ID: &str = "minecraft:missingno";
// Vanilla `AtlasManager.java:44` and `SkyRenderer.java:44-45, 125-131, 149-157`.
const CELESTIAL_SPRITES: &[(CelestialTextureKind, &str)] = &[
    (CelestialTextureKind::Sun, "minecraft:sun"),
    (CelestialTextureKind::MoonFull, "minecraft:moon/full_moon"),
    (
        CelestialTextureKind::MoonWaningGibbous,
        "minecraft:moon/waning_gibbous",
    ),
    (
        CelestialTextureKind::MoonThirdQuarter,
        "minecraft:moon/third_quarter",
    ),
    (
        CelestialTextureKind::MoonWaningCrescent,
        "minecraft:moon/waning_crescent",
    ),
    (CelestialTextureKind::MoonNew, "minecraft:moon/new_moon"),
    (
        CelestialTextureKind::MoonWaxingCrescent,
        "minecraft:moon/waxing_crescent",
    ),
    (
        CelestialTextureKind::MoonFirstQuarter,
        "minecraft:moon/first_quarter",
    ),
    (
        CelestialTextureKind::MoonWaxingGibbous,
        "minecraft:moon/waxing_gibbous",
    ),
    (CelestialTextureKind::EndFlash, "minecraft:end_flash"),
];

pub(crate) fn load_sky_textures(
    renderer: &mut bbb_client_render::Renderer,
    roots: Option<&PackRoots>,
) {
    let Some(roots) = roots else {
        tracing::warn!(
            "continuing without vanilla sky textures because pack roots are unavailable"
        );
        return;
    };
    if let Err(err) = try_load_end_sky_texture(renderer, roots) {
        tracing::warn!(?err, "continuing without vanilla End sky texture");
    }
    if let Err(err) = try_load_celestial_textures(renderer, roots) {
        tracing::warn!(
            ?err,
            "continuing without vanilla sun/moon celestial textures"
        );
    }
    if let Err(err) = try_load_cloud_texture(renderer, roots) {
        tracing::warn!(?err, "continuing without vanilla cloud texture");
    }
    if let Err(err) = try_load_weather_textures(renderer, roots) {
        tracing::warn!(?err, "continuing without vanilla weather textures");
    }
    if let Err(err) = try_load_world_border_texture(renderer, roots) {
        tracing::warn!(
            ?err,
            "continuing without vanilla world border forcefield texture"
        );
    }
}

pub(crate) fn try_load_sky_textures(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    try_load_end_sky_texture(renderer, roots)?;
    try_load_celestial_textures(renderer, roots)?;
    try_load_cloud_texture(renderer, roots)?;
    try_load_weather_textures(renderer, roots)?;
    try_load_world_border_texture(renderer, roots)
}

fn try_load_end_sky_texture(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    let image = load_end_sky_image(roots)?;
    renderer.upload_end_sky_texture_with_sampling(
        image.width,
        image.height,
        &image.rgba,
        standalone_sampling(&image),
    )?;
    tracing::info!("loaded vanilla End sky texture");
    Ok(())
}

fn try_load_celestial_textures(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    let celestial_images = load_celestial_images(roots)?;
    renderer.upload_celestial_textures(&celestial_images)?;
    tracing::info!("loaded vanilla sun/moon celestial textures");
    Ok(())
}

fn try_load_cloud_texture(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    match load_cloud_image(roots)? {
        Some(image) => {
            renderer.upload_cloud_texture(&image)?;
            tracing::info!("loaded vanilla cloud texture");
        }
        None => {
            // Matches Vanilla `CloudRenderer.prepare`/`apply`: absent cloud map clears clouds.
            renderer.clear_cloud_texture();
            tracing::info!("cleared cloud texture because minecraft:{CLOUD_TEXTURE} is absent");
        }
    }
    Ok(())
}

fn try_load_weather_textures(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    let images = load_weather_images(roots)?;
    renderer.upload_weather_textures(&images)?;
    tracing::info!("loaded vanilla rain/snow weather textures");
    Ok(())
}

fn try_load_world_border_texture(
    renderer: &mut bbb_client_render::Renderer,
    roots: &PackRoots,
) -> Result<()> {
    let image = load_world_border_image(roots)?;
    renderer.upload_world_border_texture_with_sampling(
        image.width,
        image.height,
        &image.rgba,
        standalone_sampling(&image),
    )?;
    tracing::info!("loaded vanilla world border forcefield texture");
    Ok(())
}

fn load_end_sky_image(roots: &PackRoots) -> Result<SpriteImage> {
    let location = ResourceLocation::parse(END_SKY_TEXTURE)?;
    let resources = roots.resource_stack();
    let resource = resources
        .get_resource(&location)
        .with_context(|| format!("missing End sky texture minecraft:{END_SKY_TEXTURE}"))?;
    SpriteImage::from_pack_resource(
        "minecraft:textures/environment/end_sky",
        &resource,
        &resources,
    )
}

fn load_cloud_image(roots: &PackRoots) -> Result<Option<CloudTextureImage>> {
    let location = ResourceLocation::parse(CLOUD_TEXTURE)?;
    let resources = roots.resource_stack();
    let Some(resource) = resources.get_resource(&location) else {
        return Ok(None);
    };
    let image = SpriteImage::from_pack_resource(
        "minecraft:textures/environment/clouds",
        &resource,
        &resources,
    )?;
    Ok(Some(CloudTextureImage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
    }))
}

fn load_weather_images(roots: &PackRoots) -> Result<Vec<WeatherTextureImage>> {
    Ok(vec![
        load_weather_image(
            roots,
            WeatherTextureKind::Rain,
            WEATHER_RAIN_TEXTURE_PATH,
            "minecraft:textures/environment/rain",
        )?,
        load_weather_image(
            roots,
            WeatherTextureKind::Snow,
            WEATHER_SNOW_TEXTURE_PATH,
            "minecraft:textures/environment/snow",
        )?,
    ])
}

fn load_weather_image(
    roots: &PackRoots,
    kind: WeatherTextureKind,
    path: &str,
    id: &str,
) -> Result<WeatherTextureImage> {
    let location = ResourceLocation::parse(path)?;
    let resources = roots.resource_stack();
    let resource = resources
        .get_resource(&location)
        .with_context(|| format!("missing weather texture minecraft:{path}"))?;
    let image = SpriteImage::from_pack_resource(id, &resource, &resources)?;
    Ok(WeatherTextureImage {
        kind,
        width: image.width,
        height: image.height,
        sampling: standalone_sampling(&image),
        rgba: image.rgba,
    })
}

fn standalone_sampling(image: &SpriteImage) -> StandaloneTextureSampling {
    StandaloneTextureSampling::new(image.texture_metadata.blur, image.texture_metadata.clamp)
}

/// Loads vanilla `textures/misc/forcefield.png`
/// (`WorldBorderRenderer.FORCEFIELD_LOCATION`)
/// from the pack resource stack; the decoded bytes are fed to the renderer.
fn load_world_border_image(roots: &PackRoots) -> Result<SpriteImage> {
    let location = ResourceLocation::parse(WORLD_BORDER_FORCEFIELD_TEXTURE_PATH)?;
    let resources = roots.resource_stack();
    let resource = resources.get_resource(&location).with_context(|| {
        format!("missing world border texture minecraft:{WORLD_BORDER_FORCEFIELD_TEXTURE_PATH}")
    })?;
    SpriteImage::from_pack_resource("minecraft:textures/misc/forcefield", &resource, &resources)
}

fn load_celestial_images(roots: &PackRoots) -> Result<Vec<CelestialTextureImage>> {
    let definition = ResourceLocation::parse(CELESTIALS_ATLAS_DEFINITION)?;
    if roots
        .resource_stack()
        .get_resource_stack(&definition)
        .is_empty()
    {
        anyhow::bail!(
            "missing celestials atlas definition minecraft:{CELESTIALS_ATLAS_DEFINITION}"
        );
    }
    let mut sprites: HashMap<String, SpriteImage> = roots
        .load_atlas_texture_images(CELESTIALS_ATLAS_NAME)?
        .into_iter()
        .map(|image| (image.id.clone(), image))
        .collect();
    let missingno = sprites.remove(MISSING_TEXTURE_SPRITE_ID);

    CELESTIAL_SPRITES
        .iter()
        .map(|(kind, sprite_id)| {
            let image = sprites
                .remove(*sprite_id)
                .or_else(|| missingno.clone())
                .with_context(|| {
                    format!("missing sprite {sprite_id} in atlas {CELESTIALS_ATLAS_NAME}")
                })?;
            Ok(CelestialTextureImage {
                kind: *kind,
                width: image.width,
                height: image.height,
                rgba: image.rgba,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_vanilla_end_sky_texture_from_resource_stack() {
        let temp = unique_temp_dir("bbb-end-sky-texture");
        let sources = temp.join("sources").join("26.1");
        let texture_path = sources
            .join("assets")
            .join("minecraft")
            .join(END_SKY_TEXTURE);
        std::fs::create_dir_all(texture_path.parent().unwrap()).unwrap();
        write_png(&texture_path, 8, 8);
        let roots = PackRoots::from_paths(temp.clone(), sources, temp.join("unused-assets"));

        let image = load_end_sky_image(&roots).unwrap();

        assert_eq!(image.id, "minecraft:textures/environment/end_sky");
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(image.rgba.len(), 8 * 8 * 4);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn loads_vanilla_celestial_textures_from_resource_stack_in_phase_order() {
        let temp = unique_temp_dir("bbb-celestial-textures");
        let sources = temp.join("sources").join("26.1");
        let atlas_path = sources
            .join("assets")
            .join("minecraft")
            .join(CELESTIALS_ATLAS_DEFINITION);
        std::fs::create_dir_all(atlas_path.parent().unwrap()).unwrap();
        std::fs::write(
            &atlas_path,
            r#"{"sources":[{"type":"minecraft:directory","source":"environment/celestial","prefix":""}]}"#,
        )
        .unwrap();
        for (_, sprite_id) in CELESTIAL_SPRITES {
            let relative = sprite_id.strip_prefix("minecraft:").unwrap();
            let texture_path = sources
                .join("assets")
                .join("minecraft")
                .join("textures")
                .join("environment")
                .join("celestial")
                .join(format!("{relative}.png"));
            std::fs::create_dir_all(texture_path.parent().unwrap()).unwrap();
            write_png(&texture_path, 8, 8);
        }
        let roots = PackRoots::from_paths(temp.clone(), sources, temp.join("unused-assets"));

        let images = load_celestial_images(&roots).unwrap();

        assert_eq!(images.len(), CELESTIAL_SPRITES.len());
        assert_eq!(images[0].kind, CelestialTextureKind::Sun);
        assert_eq!(images[1].kind, CelestialTextureKind::MoonFull);
        assert_eq!(images[2].kind, CelestialTextureKind::MoonWaningGibbous);
        assert_eq!(
            images.last().map(|image| image.kind),
            Some(CelestialTextureKind::EndFlash)
        );
        assert!(images
            .iter()
            .all(|image| (image.width, image.height) == (8, 8)));

        // Overlay pack remaps `minecraft:sun` through `atlases/celestials.json`
        // without replacing the original `textures/environment/celestial/sun.png`.
        let pack = temp.join("celestial-pack");
        let pack_atlas = pack
            .join("assets")
            .join("minecraft")
            .join(CELESTIALS_ATLAS_DEFINITION);
        std::fs::create_dir_all(pack_atlas.parent().unwrap()).unwrap();
        std::fs::write(
            &pack_atlas,
            r#"{"sources":[{"type":"minecraft:single","resource":"minecraft:environment/celestial/custom_sun","sprite":"minecraft:sun"}]}"#,
        )
        .unwrap();
        let custom_sun = pack
            .join("assets")
            .join("minecraft")
            .join("textures")
            .join("environment")
            .join("celestial")
            .join("custom_sun.png");
        std::fs::create_dir_all(custom_sun.parent().unwrap()).unwrap();
        write_png_color(&custom_sun, 4, 4, [200, 120, 40, 255]);

        let remapped_roots = roots.with_resource_pack_dirs([pack]);
        let remapped = load_celestial_images(&remapped_roots).unwrap();
        assert_eq!(remapped[0].kind, CelestialTextureKind::Sun);
        assert_eq!((remapped[0].width, remapped[0].height), (4, 4));
        assert_eq!(&remapped[0].rgba[..4], &[200, 120, 40, 255]);

        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn loads_vanilla_cloud_texture_from_resource_stack() {
        let temp = unique_temp_dir("bbb-cloud-texture");
        let sources = temp.join("sources").join("26.1");
        let texture_path = sources.join("assets").join("minecraft").join(CLOUD_TEXTURE);
        std::fs::create_dir_all(texture_path.parent().unwrap()).unwrap();
        write_png(&texture_path, 4, 2);
        let roots = PackRoots::from_paths(temp.clone(), sources, temp.join("unused-assets"));

        let image = load_cloud_image(&roots)
            .unwrap()
            .expect("cloud texture should load when present");

        assert_eq!((image.width, image.height), (4, 2));
        assert_eq!(image.rgba.len(), 4 * 2 * 4);

        let filter_pack = temp.join("filter-pack");
        std::fs::create_dir_all(&filter_pack).unwrap();
        std::fs::write(
            filter_pack.join("pack.mcmeta"),
            r#"{"filter":{"block":[{"namespace":"minecraft","path":"textures/environment/clouds\\.png"}]}}"#,
        )
        .unwrap();
        let filtered_roots = roots.with_resource_pack_dirs([filter_pack]);
        assert!(load_cloud_image(&filtered_roots).unwrap().is_none());

        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn loads_vanilla_weather_textures_from_resource_stack_in_rain_snow_order() {
        let temp = unique_temp_dir("bbb-weather-textures");
        let sources = temp.join("sources").join("26.1");
        for path in [WEATHER_RAIN_TEXTURE_PATH, WEATHER_SNOW_TEXTURE_PATH] {
            let texture_path = sources.join("assets").join("minecraft").join(path);
            std::fs::create_dir_all(texture_path.parent().unwrap()).unwrap();
            write_png(&texture_path, 4, 4);
        }
        std::fs::write(
            sources
                .join("assets")
                .join("minecraft")
                .join(format!("{WEATHER_RAIN_TEXTURE_PATH}.mcmeta")),
            br#"{"texture":{"blur":true,"clamp":true}}"#,
        )
        .unwrap();
        let roots = PackRoots::from_paths(temp.clone(), sources, temp.join("unused-assets"));

        let images = load_weather_images(&roots).unwrap();

        assert_eq!(images.len(), 2);
        assert_eq!(images[0].kind, WeatherTextureKind::Rain);
        assert_eq!(images[1].kind, WeatherTextureKind::Snow);
        assert_eq!(
            images[0].sampling,
            StandaloneTextureSampling::new(true, true)
        );
        assert_eq!(images[1].sampling, StandaloneTextureSampling::default());
        assert!(images
            .iter()
            .all(|image| (image.width, image.height, image.rgba.len()) == (4, 4, 4 * 4 * 4)));
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn loads_vanilla_world_border_forcefield_texture_from_resource_stack() {
        let temp = unique_temp_dir("bbb-client-world-border-texture");
        let sources = temp.join("sources").join("26.1");
        let texture_path = sources
            .join("assets")
            .join("minecraft")
            .join(WORLD_BORDER_FORCEFIELD_TEXTURE_PATH);
        std::fs::create_dir_all(texture_path.parent().unwrap()).unwrap();
        write_png(&texture_path, 32, 32);
        let roots = PackRoots::from_paths(temp.clone(), sources, temp.join("unused-assets"));

        let image = load_world_border_image(&roots).unwrap();

        assert_eq!(image.id, "minecraft:textures/misc/forcefield");
        assert_eq!((image.width, image.height), (32, 32));
        assert_eq!(image.rgba.len(), 32 * 32 * 4);
        std::fs::remove_dir_all(temp).unwrap();
    }

    fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
        let nanos = bbb_client_clock::SystemTime::now()
            .duration_since(bbb_client_clock::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    fn write_png(path: &std::path::Path, width: u32, height: u32) {
        write_png_color(path, width, height, [7, 11, 13, 255]);
    }

    fn write_png_color(path: &std::path::Path, width: u32, height: u32, rgba: [u8; 4]) {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        image.save(path).unwrap();
    }
}
