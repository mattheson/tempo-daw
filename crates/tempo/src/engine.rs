use slotmap::{new_key_type, SlotMap};

new_key_type! { struct NodeId; }

pub struct AudioEngine {
    config: AudioEngineConfig,
}

pub struct AudioGraph {
    nodes: SlotMap<NodeId, Box<dyn AudioNode>>,
}

impl AudioGraph {
    pub fn new(config: &AudioEngineConfig) -> Self {
        let nodes: SlotMap<NodeId, Box<dyn AudioNode>> = SlotMap::with_key();

        Self {
            nodes: SlotMap::with_key(),
        }
    }
    pub fn add_node(node: impl AudioNode, connection: NodeConnection) {}
    // pub fn reset(&mut self, config: &AudioEngineConfig) {

    // }
}

pub struct NodeConnection {
    pub from: SourceNode,
    pub to: TargetNode,
}

pub enum SourceNode {
    Node(NodeId),
    Input,
}

pub enum TargetNode {
    Node(NodeId),
    Sink,
}

#[derive(Clone)]
pub struct AudioEngineConfig {
    sample_rate: usize,
    input_channels: usize,
    output_channels: usize,
}

#[derive(Clone)]
pub struct AudioNodeConfig {
    input_channels: usize,
    output_channels: usize,
}

pub trait AudioNode {
    fn get_config(&self) -> &AudioNodeConfig;
    fn reset(&mut self, config: &AudioEngineConfig);
    fn process(&mut self, inputs: &[&[f32]], outputs: &[&mut [f32]], num_samples: usize);
}
