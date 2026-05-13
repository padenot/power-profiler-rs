pub const MAX_SAMPLES: usize = 4_000_000;

pub struct SampleBuffer {
    times:    Vec<f64>,
    voltages: Vec<f32>,
    currents: Vec<f32>,
    powers:   Vec<f32>,
    first: usize,
}

impl SampleBuffer {
    pub fn new() -> Self {
        Self {
            times:    Vec::new(),
            voltages: Vec::new(),
            currents: Vec::new(),
            powers:   Vec::new(),
            first: 0,
        }
    }

    pub fn push(&mut self, time_ms: f64, voltage: f32, current: f32, power: f32) {
        let time_ms = (time_ms * 1000.0).round() / 1000.0;
        if self.times.len() < MAX_SAMPLES {
            self.times.push(time_ms);
            self.voltages.push(voltage);
            self.currents.push(current);
            self.powers.push(power);
        } else {
            self.times[self.first]    = time_ms;
            self.voltages[self.first] = voltage;
            self.currents[self.first] = current;
            self.powers[self.first]   = power;
            self.first = (self.first + 1) % MAX_SAMPLES;
        }
    }

    pub fn reset(&mut self) {
        self.times.clear();
        self.voltages.clear();
        self.currents.clear();
        self.powers.clear();
        self.first = 0;
    }

    pub fn len(&self) -> usize { self.times.len() }
    pub fn is_empty(&self) -> bool { self.times.is_empty() }

    pub fn ordered(&self) -> (Vec<f64>, Vec<f32>, Vec<f32>, Vec<f32>) {
        if self.first == 0 {
            (self.times.clone(), self.voltages.clone(), self.currents.clone(), self.powers.clone())
        } else {
            let t = [&self.times[self.first..],    &self.times[..self.first]].concat();
            let v = [&self.voltages[self.first..],  &self.voltages[..self.first]].concat();
            let i = [&self.currents[self.first..],  &self.currents[..self.first]].concat();
            let p = [&self.powers[self.first..],    &self.powers[..self.first]].concat();
            (t, v, i, p)
        }
    }

    pub fn ordered_since(&self, last_ms: f64) -> (Vec<f64>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let (t, v, i, p) = self.ordered();
        let s = t.partition_point(|&x| x <= last_ms);
        (t[s..].to_vec(), v[s..].to_vec(), i[s..].to_vec(), p[s..].to_vec())
    }

    pub fn ordered_range(&self, start_ms: f64, end_ms: f64) -> (Vec<f64>, Vec<f32>, Vec<f32>, Vec<f32>) {
        let (t, v, i, p) = self.ordered();
        let s = t.partition_point(|&x| x < start_ms);
        let e = t.partition_point(|&x| x <= end_ms);
        (t[s..e].to_vec(), v[s..e].to_vec(), i[s..e].to_vec(), p[s..e].to_vec())
    }
}
