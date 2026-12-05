//! A SPIR-V binary module writer.
//!
//! [`Module`] holds a module's logical sections, filled in any order and
//! written in the order the specification requires, and interns types and
//! constants so each distinct one has one id. [`Func`] builds one function
//! body block by block, its `OpVariable`s gathered at the top of the entry
//! block where the specification wants them.
//!
//! Opcode, enumerant and GLSL.std.450 numbers are those of the SPIR-V unified
//! specification and the GLSL.std.450 extended instruction set.

use std::collections::{HashMap, HashSet};

pub const SPIRV_MAGIC: u32 = 0x0723_0203;
/// SPIR-V 1.0: what every Vulkan 1.0 device consumes.
pub const SPIRV_1_0: u32 = 0x0001_0000;

pub const OP_NAME: u32 = 5;
pub const OP_EXTENSION: u32 = 10;
pub const OP_EXT_INST_IMPORT: u32 = 11;
pub const OP_EXT_INST: u32 = 12;
pub const OP_MEMORY_MODEL: u32 = 14;
pub const OP_ENTRY_POINT: u32 = 15;
pub const OP_EXECUTION_MODE: u32 = 16;
pub const OP_CAPABILITY: u32 = 17;
pub const OP_TYPE_VOID: u32 = 19;
pub const OP_TYPE_BOOL: u32 = 20;
pub const OP_TYPE_INT: u32 = 21;
pub const OP_TYPE_FLOAT: u32 = 22;
pub const OP_TYPE_VECTOR: u32 = 23;
pub const OP_TYPE_MATRIX: u32 = 24;
pub const OP_TYPE_IMAGE: u32 = 25;
pub const OP_TYPE_SAMPLER: u32 = 26;
pub const OP_TYPE_SAMPLED_IMAGE: u32 = 27;
pub const OP_TYPE_ARRAY: u32 = 28;
pub const OP_TYPE_RUNTIME_ARRAY: u32 = 29;
pub const OP_TYPE_STRUCT: u32 = 30;
pub const OP_TYPE_POINTER: u32 = 32;
pub const OP_TYPE_FUNCTION: u32 = 33;
pub const OP_CONSTANT_TRUE: u32 = 41;
pub const OP_CONSTANT_FALSE: u32 = 42;
pub const OP_CONSTANT: u32 = 43;
pub const OP_CONSTANT_COMPOSITE: u32 = 44;
pub const OP_CONSTANT_NULL: u32 = 46;
pub const OP_FUNCTION: u32 = 54;
pub const OP_FUNCTION_PARAMETER: u32 = 55;
pub const OP_FUNCTION_END: u32 = 56;
pub const OP_FUNCTION_CALL: u32 = 57;
pub const OP_VARIABLE: u32 = 59;
pub const OP_LOAD: u32 = 61;
pub const OP_STORE: u32 = 62;
pub const OP_ACCESS_CHAIN: u32 = 65;
pub const OP_ARRAY_LENGTH: u32 = 68;
pub const OP_DECORATE: u32 = 71;
pub const OP_MEMBER_DECORATE: u32 = 72;
pub const OP_VECTOR_EXTRACT_DYNAMIC: u32 = 77;
pub const OP_VECTOR_INSERT_DYNAMIC: u32 = 78;
pub const OP_VECTOR_SHUFFLE: u32 = 79;
pub const OP_COMPOSITE_CONSTRUCT: u32 = 80;
pub const OP_COMPOSITE_EXTRACT: u32 = 81;
pub const OP_COMPOSITE_INSERT: u32 = 82;
pub const OP_COPY_OBJECT: u32 = 83;
pub const OP_TRANSPOSE: u32 = 84;
pub const OP_SAMPLED_IMAGE: u32 = 86;
pub const OP_IMAGE_SAMPLE_IMPLICIT_LOD: u32 = 87;
pub const OP_IMAGE_SAMPLE_EXPLICIT_LOD: u32 = 88;
pub const OP_IMAGE_FETCH: u32 = 95;
pub const OP_IMAGE: u32 = 100;
pub const OP_IMAGE_QUERY_SIZE_LOD: u32 = 103;
pub const OP_IMAGE_QUERY_LEVELS: u32 = 106;
pub const OP_CONVERT_F_TO_U: u32 = 109;
pub const OP_CONVERT_F_TO_S: u32 = 110;
pub const OP_CONVERT_S_TO_F: u32 = 111;
pub const OP_CONVERT_U_TO_F: u32 = 112;
pub const OP_BITCAST: u32 = 124;
pub const OP_S_NEGATE: u32 = 126;
pub const OP_F_NEGATE: u32 = 127;
pub const OP_I_ADD: u32 = 128;
pub const OP_F_ADD: u32 = 129;
pub const OP_I_SUB: u32 = 130;
pub const OP_F_SUB: u32 = 131;
pub const OP_I_MUL: u32 = 132;
pub const OP_F_MUL: u32 = 133;
pub const OP_U_DIV: u32 = 134;
pub const OP_S_DIV: u32 = 135;
pub const OP_F_DIV: u32 = 136;
pub const OP_U_MOD: u32 = 137;
pub const OP_S_REM: u32 = 138;
pub const OP_S_MOD: u32 = 139;
pub const OP_F_REM: u32 = 140;
pub const OP_F_MOD: u32 = 141;
pub const OP_VECTOR_TIMES_SCALAR: u32 = 142;
pub const OP_MATRIX_TIMES_SCALAR: u32 = 143;
pub const OP_VECTOR_TIMES_MATRIX: u32 = 144;
pub const OP_MATRIX_TIMES_VECTOR: u32 = 145;
pub const OP_MATRIX_TIMES_MATRIX: u32 = 146;
pub const OP_DOT: u32 = 148;
pub const OP_ANY: u32 = 154;
pub const OP_ALL: u32 = 155;
pub const OP_IS_NAN: u32 = 156;
pub const OP_IS_INF: u32 = 157;
pub const OP_LOGICAL_EQUAL: u32 = 164;
pub const OP_LOGICAL_NOT_EQUAL: u32 = 165;
pub const OP_LOGICAL_OR: u32 = 166;
pub const OP_LOGICAL_AND: u32 = 167;
pub const OP_LOGICAL_NOT: u32 = 168;
pub const OP_SELECT: u32 = 169;
pub const OP_I_EQUAL: u32 = 170;
pub const OP_I_NOT_EQUAL: u32 = 171;
pub const OP_U_GREATER_THAN: u32 = 172;
pub const OP_S_GREATER_THAN: u32 = 173;
pub const OP_U_GREATER_THAN_EQUAL: u32 = 174;
pub const OP_S_GREATER_THAN_EQUAL: u32 = 175;
pub const OP_U_LESS_THAN: u32 = 176;
pub const OP_S_LESS_THAN: u32 = 177;
pub const OP_U_LESS_THAN_EQUAL: u32 = 178;
pub const OP_S_LESS_THAN_EQUAL: u32 = 179;
pub const OP_F_ORD_EQUAL: u32 = 180;
pub const OP_F_UNORD_NOT_EQUAL: u32 = 183;
pub const OP_F_ORD_LESS_THAN: u32 = 184;
pub const OP_F_ORD_GREATER_THAN: u32 = 186;
pub const OP_F_ORD_LESS_THAN_EQUAL: u32 = 188;
pub const OP_F_ORD_GREATER_THAN_EQUAL: u32 = 190;
pub const OP_SHIFT_RIGHT_LOGICAL: u32 = 194;
pub const OP_SHIFT_RIGHT_ARITHMETIC: u32 = 195;
pub const OP_SHIFT_LEFT_LOGICAL: u32 = 196;
pub const OP_BITWISE_OR: u32 = 197;
pub const OP_BITWISE_XOR: u32 = 198;
pub const OP_BITWISE_AND: u32 = 199;
pub const OP_NOT: u32 = 200;
pub const OP_DPDX: u32 = 207;
pub const OP_DPDY: u32 = 208;
pub const OP_FWIDTH: u32 = 209;
pub const OP_CONTROL_BARRIER: u32 = 224;
pub const OP_ATOMIC_STORE: u32 = 228;
pub const OP_ATOMIC_I_ADD: u32 = 234;
pub const OP_PHI: u32 = 245;
pub const OP_LOOP_MERGE: u32 = 246;
pub const OP_SELECTION_MERGE: u32 = 247;
pub const OP_LABEL: u32 = 248;
pub const OP_BRANCH: u32 = 249;
pub const OP_BRANCH_CONDITIONAL: u32 = 250;
pub const OP_SWITCH: u32 = 251;
pub const OP_KILL: u32 = 252;
pub const OP_RETURN: u32 = 253;
pub const OP_RETURN_VALUE: u32 = 254;
pub const OP_UNREACHABLE: u32 = 255;

// GLSL.std.450 extended instructions.
pub const GL_ROUND_EVEN: u32 = 2;
pub const GL_TRUNC: u32 = 3;
pub const GL_F_ABS: u32 = 4;
pub const GL_S_ABS: u32 = 5;
pub const GL_F_SIGN: u32 = 6;
pub const GL_S_SIGN: u32 = 7;
pub const GL_FLOOR: u32 = 8;
pub const GL_CEIL: u32 = 9;
pub const GL_FRACT: u32 = 10;
pub const GL_RADIANS: u32 = 11;
pub const GL_DEGREES: u32 = 12;
pub const GL_SIN: u32 = 13;
pub const GL_COS: u32 = 14;
pub const GL_TAN: u32 = 15;
pub const GL_ASIN: u32 = 16;
pub const GL_ACOS: u32 = 17;
pub const GL_ATAN: u32 = 18;
pub const GL_SINH: u32 = 19;
pub const GL_COSH: u32 = 20;
pub const GL_TANH: u32 = 21;
pub const GL_ATAN2: u32 = 25;
pub const GL_POW: u32 = 26;
pub const GL_EXP: u32 = 27;
pub const GL_LOG: u32 = 28;
pub const GL_EXP2: u32 = 29;
pub const GL_LOG2: u32 = 30;
pub const GL_SQRT: u32 = 31;
pub const GL_INVERSE_SQRT: u32 = 32;
pub const GL_F_MIN: u32 = 37;
pub const GL_U_MIN: u32 = 38;
pub const GL_S_MIN: u32 = 39;
pub const GL_F_MAX: u32 = 40;
pub const GL_U_MAX: u32 = 41;
pub const GL_S_MAX: u32 = 42;
pub const GL_F_CLAMP: u32 = 43;
pub const GL_U_CLAMP: u32 = 44;
pub const GL_S_CLAMP: u32 = 45;
pub const GL_F_MIX: u32 = 46;
pub const GL_STEP: u32 = 48;
pub const GL_SMOOTH_STEP: u32 = 49;
pub const GL_FMA: u32 = 50;
pub const GL_PACK_HALF_2X16: u32 = 58;
pub const GL_UNPACK_HALF_2X16: u32 = 62;
pub const GL_LENGTH: u32 = 66;
pub const GL_DISTANCE: u32 = 67;
pub const GL_CROSS: u32 = 68;
pub const GL_NORMALIZE: u32 = 69;
pub const GL_REFLECT: u32 = 71;

// Capabilities.
pub const CAP_SHADER: u32 = 1;
pub const CAP_IMAGE_QUERY: u32 = 50;
pub const CAP_MULTI_VIEW: u32 = 4439;

// Addressing and memory models.
pub const ADDRESSING_LOGICAL: u32 = 0;
pub const MEMORY_MODEL_GLSL450: u32 = 1;

// Scopes and memory semantics.
pub const SCOPE_DEVICE: u32 = 1;
pub const SEMANTICS_RELAXED: u32 = 0;

// Execution models and modes.
pub const EXEC_MODEL_VERTEX: u32 = 0;
pub const EXEC_MODEL_FRAGMENT: u32 = 4;
pub const EXEC_MODEL_GL_COMPUTE: u32 = 5;
pub const EXEC_MODE_ORIGIN_UPPER_LEFT: u32 = 7;
pub const EXEC_MODE_LOCAL_SIZE: u32 = 17;

// Storage classes.
pub const SC_UNIFORM_CONSTANT: u32 = 0;
pub const SC_INPUT: u32 = 1;
pub const SC_UNIFORM: u32 = 2;
pub const SC_OUTPUT: u32 = 3;
pub const SC_PUSH_CONSTANT: u32 = 9;
pub const SC_WORKGROUP: u32 = 4;
pub const SC_PRIVATE: u32 = 6;
pub const SC_FUNCTION: u32 = 7;
pub const SC_STORAGE_BUFFER: u32 = 12;

// Decorations.
pub const DECO_BLOCK: u32 = 2;
pub const DECO_COL_MAJOR: u32 = 5;
pub const DECO_ARRAY_STRIDE: u32 = 6;
pub const DECO_MATRIX_STRIDE: u32 = 7;
pub const DECO_BUILT_IN: u32 = 11;
pub const DECO_FLAT: u32 = 14;
pub const DECO_NON_WRITABLE: u32 = 24;
pub const DECO_LOCATION: u32 = 30;
pub const DECO_INDEX: u32 = 32;
pub const DECO_BINDING: u32 = 33;
pub const DECO_DESCRIPTOR_SET: u32 = 34;
pub const DECO_OFFSET: u32 = 35;

// Built-ins.
pub const BUILTIN_POSITION: u32 = 0;
pub const BUILTIN_FRAG_COORD: u32 = 15;
pub const BUILTIN_GLOBAL_INVOCATION_ID: u32 = 28;
pub const BUILTIN_VERTEX_INDEX: u32 = 42;
pub const BUILTIN_INSTANCE_INDEX: u32 = 43;
pub const BUILTIN_VIEW_INDEX: u32 = 4440;

// Image dimensions and operands.
pub const DIM_2D: u32 = 1;
pub const IMAGE_FORMAT_UNKNOWN: u32 = 0;
pub const IMAGE_OPERAND_LOD: u32 = 0x2;
pub const IMAGE_OPERAND_GRAD: u32 = 0x4;

// Control.
pub const SELECTION_CONTROL_NONE: u32 = 0;
pub const LOOP_CONTROL_NONE: u32 = 0;
pub const FUNCTION_CONTROL_NONE: u32 = 0;

/// Appends one instruction: the word count and opcode, then the operands.
pub fn inst(out: &mut Vec<u32>, op: u32, operands: &[u32]) {
    out.push(((operands.len() as u32 + 1) << 16) | op);
    out.extend_from_slice(operands);
}

/// Appends a literal string operand: UTF-8, nul-terminated, padded to a word.
pub fn string(out: &mut Vec<u32>, text: &str) {
    let mut word = 0u32;
    let mut shift = 0;
    for b in text.as_bytes() {
        word |= u32::from(*b) << shift;
        shift += 8;
        if shift == 32 {
            out.push(word);
            word = 0;
            shift = 0;
        }
    }
    // The terminating nul (and padding) is the rest of this word, or a
    // whole zero word when the text filled the last one.
    out.push(word);
}

/// The words of a module as the little-endian bytes a device reads.
pub fn to_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A module's logical sections and its id allocator.
pub struct Module {
    bound: u32,
    version: u32,
    capabilities: Vec<u32>,
    extensions: Vec<String>,
    /// The `GLSL.std.450` import's id, for [`OP_EXT_INST`].
    pub glsl: u32,
    entry_points: Vec<u32>,
    execution_modes: Vec<u32>,
    annotations: Vec<u32>,
    /// Types, constants and global variables, in definition order.
    globals: Vec<u32>,
    functions: Vec<u32>,
    interned: HashMap<Vec<u32>, u32>,
    constants: HashSet<u32>,
}

impl Default for Module {
    fn default() -> Self {
        Module::new()
    }
}

impl Module {
    /// An empty SPIR-V 1.0 shader module.
    pub fn new() -> Module {
        let mut m = Module {
            bound: 1,
            version: SPIRV_1_0,
            capabilities: Vec::new(),
            extensions: Vec::new(),
            glsl: 0,
            entry_points: Vec::new(),
            execution_modes: Vec::new(),
            annotations: Vec::new(),
            globals: Vec::new(),
            functions: Vec::new(),
            interned: HashMap::new(),
            constants: HashSet::new(),
        };
        m.glsl = m.id();
        m.capability(CAP_SHADER);
        m
    }

    /// A fresh id.
    pub fn id(&mut self) -> u32 {
        let id = self.bound;
        self.bound += 1;
        id
    }

    pub fn capability(&mut self, cap: u32) {
        if !self.capabilities.contains(&cap) {
            self.capabilities.push(cap);
        }
    }

    pub fn extension(&mut self, name: &str) {
        if !self.extensions.iter().any(|e| e == name) {
            self.extensions.push(name.to_owned());
        }
    }

    /// A type instruction (`op result operands...`), one id per distinct
    /// instruction.
    pub fn intern_type(&mut self, op: u32, operands: &[u32]) -> u32 {
        let mut key = Vec::with_capacity(operands.len() + 2);
        key.push(op);
        key.push(0);
        key.extend_from_slice(operands);
        if let Some(id) = self.interned.get(&key) {
            return *id;
        }
        let id = self.id();
        let mut words = Vec::with_capacity(operands.len() + 1);
        words.push(id);
        words.extend_from_slice(operands);
        inst(&mut self.globals, op, &words);
        self.interned.insert(key, id);
        id
    }

    /// A constant instruction (`op type result operands...`), one id per
    /// distinct instruction.
    pub fn intern_const(&mut self, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let mut key = Vec::with_capacity(operands.len() + 2);
        key.push(op);
        key.push(ty);
        key.extend_from_slice(operands);
        if let Some(id) = self.interned.get(&key) {
            return *id;
        }
        let id = self.id();
        let mut words = Vec::with_capacity(operands.len() + 2);
        words.push(ty);
        words.push(id);
        words.extend_from_slice(operands);
        inst(&mut self.globals, op, &words);
        self.interned.insert(key, id);
        self.constants.insert(id);
        id
    }

    /// Whether `id` is a constant this module interned.
    pub fn is_constant(&self, id: u32) -> bool {
        self.constants.contains(&id)
    }

    pub fn type_void(&mut self) -> u32 {
        self.intern_type(OP_TYPE_VOID, &[])
    }
    pub fn type_bool(&mut self) -> u32 {
        self.intern_type(OP_TYPE_BOOL, &[])
    }
    pub fn type_f32(&mut self) -> u32 {
        self.intern_type(OP_TYPE_FLOAT, &[32])
    }
    pub fn type_i32(&mut self) -> u32 {
        self.intern_type(OP_TYPE_INT, &[32, 1])
    }
    pub fn type_u32(&mut self) -> u32 {
        self.intern_type(OP_TYPE_INT, &[32, 0])
    }
    pub fn type_vector(&mut self, component: u32, count: u32) -> u32 {
        self.intern_type(OP_TYPE_VECTOR, &[component, count])
    }
    pub fn type_matrix(&mut self, column: u32, count: u32) -> u32 {
        self.intern_type(OP_TYPE_MATRIX, &[column, count])
    }
    pub fn type_pointer(&mut self, storage: u32, base: u32) -> u32 {
        self.intern_type(OP_TYPE_POINTER, &[storage, base])
    }
    pub fn type_function(&mut self, ret: u32, params: &[u32]) -> u32 {
        let mut ops = Vec::with_capacity(params.len() + 1);
        ops.push(ret);
        ops.extend_from_slice(params);
        self.intern_type(OP_TYPE_FUNCTION, &ops)
    }
    pub fn type_sampler(&mut self) -> u32 {
        self.intern_type(OP_TYPE_SAMPLER, &[])
    }
    pub fn type_sampled_image(&mut self, image: u32) -> u32 {
        self.intern_type(OP_TYPE_SAMPLED_IMAGE, &[image])
    }
    /// A sampled 2D float image.
    pub fn type_image_2d(&mut self) -> u32 {
        let f = self.type_f32();
        self.intern_type(
            OP_TYPE_IMAGE,
            &[f, DIM_2D, 0, 0, 0, 1, IMAGE_FORMAT_UNKNOWN],
        )
    }

    /// A struct of its own id, never shared with an identical one: a type an
    /// interface decorates (`Block`, member offsets) stays apart from the
    /// plain values of the same shape.
    pub fn type_struct_unique(&mut self, members: &[u32]) -> u32 {
        let id = self.id();
        let mut words = Vec::with_capacity(members.len() + 1);
        words.push(id);
        words.extend_from_slice(members);
        inst(&mut self.globals, OP_TYPE_STRUCT, &words);
        id
    }

    /// A plain struct value type, interned by its members.
    pub fn type_struct(&mut self, members: &[u32]) -> u32 {
        self.intern_type(OP_TYPE_STRUCT, members)
    }

    /// A sized array, decorated with its stride on first use.
    pub fn type_array(&mut self, element: u32, len: u32, stride: u32) -> u32 {
        let len_id = self.const_u32(len);
        let key = vec![OP_TYPE_ARRAY, 0, element, len_id, stride];
        if let Some(id) = self.interned.get(&key) {
            return *id;
        }
        let id = self.id();
        inst(&mut self.globals, OP_TYPE_ARRAY, &[id, element, len_id]);
        self.decorate(id, DECO_ARRAY_STRIDE, &[stride]);
        self.interned.insert(key, id);
        id
    }

    /// A sized array of no explicit layout: for `Workgroup`, `Private` and
    /// `Function` storage, which take none.
    pub fn type_array_unlaid(&mut self, element: u32, len: u32) -> u32 {
        let len_id = self.const_u32(len);
        let key = vec![OP_TYPE_ARRAY, 1, element, len_id];
        if let Some(id) = self.interned.get(&key) {
            return *id;
        }
        let id = self.id();
        inst(&mut self.globals, OP_TYPE_ARRAY, &[id, element, len_id]);
        self.interned.insert(key, id);
        id
    }

    /// A runtime-sized array, decorated with its stride on first use.
    pub fn type_runtime_array(&mut self, element: u32, stride: u32) -> u32 {
        let key = vec![OP_TYPE_RUNTIME_ARRAY, 0, element, stride];
        if let Some(id) = self.interned.get(&key) {
            return *id;
        }
        let id = self.id();
        inst(&mut self.globals, OP_TYPE_RUNTIME_ARRAY, &[id, element]);
        self.decorate(id, DECO_ARRAY_STRIDE, &[stride]);
        self.interned.insert(key, id);
        id
    }

    pub fn const_u32(&mut self, v: u32) -> u32 {
        let ty = self.type_u32();
        self.intern_const(OP_CONSTANT, ty, &[v])
    }
    pub fn const_i32(&mut self, v: i32) -> u32 {
        let ty = self.type_i32();
        self.intern_const(OP_CONSTANT, ty, &[v as u32])
    }
    pub fn const_f32(&mut self, v: f32) -> u32 {
        let ty = self.type_f32();
        self.intern_const(OP_CONSTANT, ty, &[v.to_bits()])
    }
    pub fn const_bool(&mut self, v: bool) -> u32 {
        let ty = self.type_bool();
        let op = if v {
            OP_CONSTANT_TRUE
        } else {
            OP_CONSTANT_FALSE
        };
        self.intern_const(op, ty, &[])
    }
    pub fn const_null(&mut self, ty: u32) -> u32 {
        self.intern_const(OP_CONSTANT_NULL, ty, &[])
    }
    pub fn const_composite(&mut self, ty: u32, parts: &[u32]) -> u32 {
        self.intern_const(OP_CONSTANT_COMPOSITE, ty, parts)
    }

    pub fn decorate(&mut self, id: u32, decoration: u32, operands: &[u32]) {
        let mut words = Vec::with_capacity(operands.len() + 2);
        words.push(id);
        words.push(decoration);
        words.extend_from_slice(operands);
        inst(&mut self.annotations, OP_DECORATE, &words);
    }

    pub fn member_decorate(&mut self, id: u32, member: u32, decoration: u32, operands: &[u32]) {
        let mut words = Vec::with_capacity(operands.len() + 3);
        words.push(id);
        words.push(member);
        words.push(decoration);
        words.extend_from_slice(operands);
        inst(&mut self.annotations, OP_MEMBER_DECORATE, &words);
    }

    /// A global `OpVariable` of pointer type `ptr_ty`.
    pub fn global_variable(&mut self, ptr_ty: u32, storage: u32) -> u32 {
        let id = self.id();
        inst(&mut self.globals, OP_VARIABLE, &[ptr_ty, id, storage]);
        id
    }

    /// A descriptor at `binding` of `set`, of type `ty` in `storage`.
    pub fn resource(&mut self, ty: u32, storage: u32, set: u32, binding: u32) -> u32 {
        let ptr = self.type_pointer(storage, ty);
        let var = self.global_variable(ptr, storage);
        self.decorate(var, DECO_DESCRIPTOR_SET, &[set]);
        self.decorate(var, DECO_BINDING, &[binding]);
        var
    }

    /// A stage input or output: a builtin, or a `Location`, flat when asked.
    pub fn interface_var(&mut self, ty: u32, storage: u32, at: Interface) -> u32 {
        let ptr = self.type_pointer(storage, ty);
        let var = self.global_variable(ptr, storage);
        match at {
            Interface::Builtin(b) => self.decorate(var, DECO_BUILT_IN, &[b]),
            Interface::Location(l, flat) => {
                self.decorate(var, DECO_LOCATION, &[l]);
                if flat {
                    self.decorate(var, DECO_FLAT, &[]);
                }
            }
        }
        var
    }

    pub fn entry_point(&mut self, model: u32, function: u32, name: &str, interface: &[u32]) {
        let mut words = vec![model, function];
        string(&mut words, name);
        words.extend_from_slice(interface);
        inst(&mut self.entry_points, OP_ENTRY_POINT, &words);
    }

    pub fn execution_mode(&mut self, function: u32, mode: u32, args: &[u32]) {
        let mut words = vec![function, mode];
        words.extend_from_slice(args);
        inst(&mut self.execution_modes, OP_EXECUTION_MODE, &words);
    }

    /// The finished module's words.
    pub fn finish(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(
            32 + self.annotations.len() + self.globals.len() + self.functions.len(),
        );
        out.push(SPIRV_MAGIC);
        out.push(self.version);
        out.push(0); // generator: unregistered
        out.push(self.bound);
        out.push(0);
        for cap in &self.capabilities {
            inst(&mut out, OP_CAPABILITY, &[*cap]);
        }
        for ext in &self.extensions {
            let mut words = Vec::new();
            string(&mut words, ext);
            inst(&mut out, OP_EXTENSION, &words);
        }
        let mut words = vec![self.glsl];
        string(&mut words, "GLSL.std.450");
        inst(&mut out, OP_EXT_INST_IMPORT, &words);
        inst(
            &mut out,
            OP_MEMORY_MODEL,
            &[ADDRESSING_LOGICAL, MEMORY_MODEL_GLSL450],
        );
        out.extend_from_slice(&self.entry_points);
        out.extend_from_slice(&self.execution_modes);
        out.extend_from_slice(&self.annotations);
        out.extend_from_slice(&self.globals);
        out.extend_from_slice(&self.functions);
        out
    }

    /// The finished module as bytes.
    pub fn finish_bytes(&self) -> Vec<u8> {
        to_bytes(&self.finish())
    }
}

/// Where a stage input or output binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    /// A `BuiltIn`.
    Builtin(u32),
    /// A `Location`, `Flat` when the flag is set.
    Location(u32, bool),
}

/// One function under construction.
///
/// The entry block's label opens it; instructions go to the current block
/// until a terminator closes it, and [`Func::label`] opens the next. Every
/// `OpVariable` lands at the top of the entry block whenever it is asked for.
pub struct Func {
    /// Its id, for `OpFunctionCall` and `OpEntryPoint`.
    pub id: u32,
    head: Vec<u32>,
    entry: u32,
    vars: Vec<u32>,
    body: Vec<u32>,
    open: bool,
}

impl Func {
    /// A function `id` (fresh when 0) returning `ret`, of function type
    /// `fn_ty`, its parameters added with [`Func::param`] before any body.
    pub fn new(m: &mut Module, id: u32, ret: u32, fn_ty: u32) -> Func {
        let id = if id == 0 { m.id() } else { id };
        let mut head = Vec::new();
        inst(
            &mut head,
            OP_FUNCTION,
            &[ret, id, FUNCTION_CONTROL_NONE, fn_ty],
        );
        let entry = m.id();
        Func {
            id,
            head,
            entry,
            vars: Vec::new(),
            body: Vec::new(),
            open: true,
        }
    }

    /// The next parameter, of type `ty`.
    pub fn param(&mut self, m: &mut Module, ty: u32) -> u32 {
        let id = m.id();
        inst(&mut self.head, OP_FUNCTION_PARAMETER, &[ty, id]);
        id
    }

    /// A `Function` variable of value type `ty`.
    pub fn var(&mut self, m: &mut Module, ty: u32) -> u32 {
        let ptr = m.type_pointer(SC_FUNCTION, ty);
        let id = m.id();
        inst(&mut self.vars, OP_VARIABLE, &[ptr, id, SC_FUNCTION]);
        id
    }

    /// Whether the current block still takes instructions.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// An instruction with a result of type `ty`; its id.
    pub fn op(&mut self, m: &mut Module, op: u32, ty: u32, operands: &[u32]) -> u32 {
        let id = m.id();
        let mut words = Vec::with_capacity(operands.len() + 2);
        words.push(ty);
        words.push(id);
        words.extend_from_slice(operands);
        inst(&mut self.body, op, &words);
        id
    }

    /// A `GLSL.std.450` instruction with a result of type `ty`.
    pub fn ext(&mut self, m: &mut Module, ty: u32, which: u32, args: &[u32]) -> u32 {
        let mut ops = Vec::with_capacity(args.len() + 2);
        ops.push(m.glsl);
        ops.push(which);
        ops.extend_from_slice(args);
        self.op(m, OP_EXT_INST, ty, &ops)
    }

    /// An instruction without a result.
    pub fn inst(&mut self, op: u32, operands: &[u32]) {
        inst(&mut self.body, op, operands);
    }

    pub fn load(&mut self, m: &mut Module, ty: u32, ptr: u32) -> u32 {
        self.op(m, OP_LOAD, ty, &[ptr])
    }

    pub fn store(&mut self, ptr: u32, value: u32) {
        self.inst(OP_STORE, &[ptr, value]);
    }

    /// A pointer in `storage` to a `ty` reached from `base` by `indices`
    /// (ids).
    pub fn access(
        &mut self,
        m: &mut Module,
        storage: u32,
        ty: u32,
        base: u32,
        indices: &[u32],
    ) -> u32 {
        let ptr = m.type_pointer(storage, ty);
        let mut ops = Vec::with_capacity(indices.len() + 1);
        ops.push(base);
        ops.extend_from_slice(indices);
        self.op(m, OP_ACCESS_CHAIN, ptr, &ops)
    }

    pub fn extract(&mut self, m: &mut Module, ty: u32, composite: u32, index: u32) -> u32 {
        self.op(m, OP_COMPOSITE_EXTRACT, ty, &[composite, index])
    }

    pub fn construct(&mut self, m: &mut Module, ty: u32, parts: &[u32]) -> u32 {
        self.op(m, OP_COMPOSITE_CONSTRUCT, ty, parts)
    }

    /// Opens block `label` (which nothing may have opened before).
    pub fn label(&mut self, label: u32) {
        inst(&mut self.body, OP_LABEL, &[label]);
        self.open = true;
    }

    /// Ends the current block with terminator `op`.
    pub fn terminate(&mut self, op: u32, operands: &[u32]) {
        inst(&mut self.body, op, operands);
        self.open = false;
    }

    pub fn branch(&mut self, to: u32) {
        self.terminate(OP_BRANCH, &[to]);
    }

    pub fn branch_if(&mut self, cond: u32, then: u32, otherwise: u32) {
        self.terminate(OP_BRANCH_CONDITIONAL, &[cond, then, otherwise]);
    }

    /// Declares the selection construct the next branch heads, merging at
    /// `merge`.
    pub fn selection_merge(&mut self, merge: u32) {
        self.inst(OP_SELECTION_MERGE, &[merge, SELECTION_CONTROL_NONE]);
    }

    /// Declares the loop the current block heads.
    pub fn loop_merge(&mut self, merge: u32, continue_target: u32) {
        self.inst(OP_LOOP_MERGE, &[merge, continue_target, LOOP_CONTROL_NONE]);
    }

    /// Closes the function: an open last block ends in `OpReturn` for a
    /// `void` function, `OpUnreachable` otherwise.
    pub fn finish(mut self, m: &mut Module, void: bool) {
        if self.open {
            let op = if void { OP_RETURN } else { OP_UNREACHABLE };
            self.terminate(op, &[]);
        }
        m.functions.extend_from_slice(&self.head);
        inst(&mut m.functions, OP_LABEL, &[self.entry]);
        m.functions.extend_from_slice(&self.vars);
        m.functions.extend_from_slice(&self.body);
        inst(&mut m.functions, OP_FUNCTION_END, &[]);
    }
}

/// Runs the Khronos validator (`spirv-val`) on module `bytes` for
/// `target_env` (`vulkan1.0`, …): `None` when it is not installed, else its
/// verdict and, on failure, its report. A test tool.
#[doc(hidden)]
pub fn khronos_validate(bytes: &[u8], target_env: &str) -> Option<Result<(), String>> {
    use std::io::Write as _;
    use std::process::{Command, Stdio};
    let mut child = Command::new("spirv-val")
        .args(["--target-env", target_env, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(bytes).ok()?;
    let out = child.wait_with_output().ok()?;
    Some(if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_string_is_nul_terminated_and_word_padded() {
        let mut w = Vec::new();
        string(&mut w, "main");
        assert_eq!(w, vec![u32::from_le_bytes(*b"main"), 0]);
        let mut w = Vec::new();
        string(&mut w, "abc");
        assert_eq!(w, vec![u32::from_le_bytes(*b"abc\0")]);
    }

    #[test]
    fn types_and_constants_intern_but_unique_structs_do_not() {
        let mut m = Module::new();
        let f = m.type_f32();
        assert_eq!(m.type_f32(), f);
        let v = m.type_vector(f, 4);
        assert_eq!(m.type_vector(f, 4), v);
        assert_eq!(m.const_f32(1.0), m.const_f32(1.0));
        assert_ne!(m.type_struct_unique(&[v]), m.type_struct_unique(&[v]));
        assert_eq!(m.type_struct(&[v]), m.type_struct(&[v]));
    }

    #[test]
    fn a_module_opens_with_its_header() {
        let mut m = Module::new();
        let void = m.type_void();
        let fn_ty = m.type_function(void, &[]);
        let f = Func::new(&mut m, 0, void, fn_ty);
        let id = f.id;
        f.finish(&mut m, true);
        m.entry_point(EXEC_MODEL_GL_COMPUTE, id, "main", &[]);
        m.execution_mode(id, EXEC_MODE_LOCAL_SIZE, &[1, 1, 1]);
        let words = m.finish();
        assert_eq!(words[0], SPIRV_MAGIC);
        assert_eq!(words[1], SPIRV_1_0);
        assert_eq!(words[3], m.bound);
    }
}
