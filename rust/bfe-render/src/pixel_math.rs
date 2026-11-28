//! Arithmetic for fountain textures and water geometry.
pub trait Math {fn pow(x:f64,y:f64)->f64;fn sin(x:f64)->f64;fn cos(x:f64)->f64;fn hypot(x:f64,y:f64)->f64;fn hypot3(x:f64,y:f64,z:f64)->f64;}
// Native fixtures use the same operation order as V8's Math builtins.
// std::powf and the platform libm are not pixel-byte reference oracles.
pub struct V8;
impl Math for V8 {
    fn pow(x:f64,y:f64)->f64{v8math::pow(x,y)}
    fn sin(x:f64)->f64{v8math::sin(x)}
    fn cos(x:f64)->f64{v8math::cos(x)}
    fn hypot(x:f64,y:f64)->f64{v8math::hypot(x,y)}
    fn hypot3(x:f64,y:f64,z:f64)->f64{v8math::hypot3(x,y,z)}
}
