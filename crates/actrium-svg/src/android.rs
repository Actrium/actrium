//! Kotlin owns the Bitmap. The direct buffer never escapes the worker callback.
use jni::{
    JNIEnv,
    objects::{GlobalRef, JObject, JString, JValue},
    sys::{jint, jlong},
};

fn deliver(
    env: &mut JNIEnv<'_>,
    view: &GlobalRef,
    generation: jlong,
    w: jint,
    h: jint,
    data: Option<&[u8]>,
) -> jni::errors::Result<()> {
    env.with_local_frame(4, |env| {
        let buffer = if let Some(data) = data {
            // SAFETY: The worker holds the Arc across onPixels, which only reads
            // from this buffer and copies it before posting to the UI thread.
            JObject::from(unsafe {
                env.new_direct_byte_buffer(data.as_ptr().cast_mut(), data.len())?
            })
        } else {
            JObject::null()
        };
        env.call_method(
            view.as_obj(),
            "onPixels",
            "(JIILjava/nio/ByteBuffer;)V",
            &[
                JValue::Long(generation),
                JValue::Int(w),
                JValue::Int(h),
                JValue::Object(&buffer),
            ],
        )?;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_actrium_app_renderer_ActriumSvgView_submit(
    mut env: JNIEnv<'_>,
    view: JObject<'_>,
    xml: JString<'_>,
    w: jint,
    h: jint,
    align: jint,
    generation: jlong,
) -> jlong {
    let (Ok(vm), Ok(view), Ok(source)) = (
        env.get_java_vm(),
        env.new_global_ref(view),
        env.get_string(&xml),
    ) else {
        return 0;
    };
    let source: String = source.into();
    let Ok(align) = u8::try_from(align) else {
        return 0;
    };
    super::worker::submit(
        &source,
        w as u32,
        h as u32,
        align,
        Box::new(move |data| match vm.attach_current_thread_as_daemon() {
            Ok(mut env) => {
                if let Err(error) = deliver(&mut env, &view, generation, w, h, data) {
                    log::error!("SVG JNI callback failed: {error}");
                    if matches!(env.exception_check(), Ok(true)) {
                        let _ = env.exception_describe();
                        let _ = env.exception_clear();
                    }
                }
            }
            Err(error) => log::error!("Cannot attach SVG worker to JVM: {error}"),
        }),
    ) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_actrium_app_renderer_ActriumSvgView_cancel(
    _env: JNIEnv<'_>,
    _view: JObject<'_>,
    id: jlong,
) {
    super::actrium_svg_cancel(id as u64);
}
