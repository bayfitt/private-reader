use crate::*;
use jni::{objects::{JByteArray,JClass,JString},sys::jstring,JNIEnv};
fn reply(env:&JNIEnv,result:Result<serde_json::Value>)->jstring {
    let v=match result {Ok(v)=>v,Err(e)=>serde_json::json!({"error":e})};
    env.new_string(v.to_string()).map(|s|s.into_raw()).unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_pins(env:JNIEnv,_:JClass)->jstring {reply(&env,Ok(library::root().clone()))}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_catalog(env:JNIEnv,_:JClass,body:JByteArray)->jstring {
    let result=env.convert_byte_array(body).map_err(|_|"Invalid catalog buffer".into()).and_then(|b|{
        let ordered=serde_json::from_slice::<serde_json::Value>(&b)
            .ok().is_some_and(|value|value["kind"]=="sefaria-order-v1");
        if ordered {library::order_public_catalog(&b)} else {library::catalog(&b)}
    });reply(&env,result)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_metadata(env:JNIEnv,_:JClass,body:JByteArray)->jstring {
    let result=env.convert_byte_array(body).map_err(|_|"Invalid metadata buffer".into()).and_then(|b|library::metadata(&b));reply(&env,result)
}
#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_verify(env:JNIEnv,_:JClass,body:JByteArray)->jstring {
    let result=env.convert_byte_array(body).map_err(|_|"Invalid source buffer".into()).and_then(|b|library::verify_packet(&b)).map(|c|serde_json::json!({"ok":true,"verses":c.verses}));reply(&env,result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_pointed(
    mut env:JNIEnv,_:JClass,meta:JString,section:jni::sys::jint,
)->jstring {
    let result=(||->Result<serde_json::Value>{
        let value:String=env.get_string(&meta).map_err(|_|"Invalid metadata argument")?.into();
        let metadata:serde_json::Value=serde_json::from_str(&value).map_err(|_|"Invalid metadata JSON")?;
        Ok(serde_json::json!({"key":library::preferred_pointed(&metadata,section as usize)}))
    })();
    reply(&env,result)
}

#[no_mangle]
pub extern "system" fn Java_com_bayfitt_reader_gpu_LibraryBridge_links(mut env:JNIEnv,_:JClass,reference:JString,body:JByteArray)->jstring {
 let result=(||{let r:String=env.get_string(&reference).map_err(|_|"Invalid link reference")?.into();let b=env.convert_byte_array(body).map_err(|_|"Invalid links buffer")?;library::links(&r,&b)})();reply(&env,result)
}
