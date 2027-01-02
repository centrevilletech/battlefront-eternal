//! Bounded identities for live resources. A standard HashMap may rehash after
//! enough removals even below its original capacity; this table closes probe
//! clusters in place, so long battles and repeated respawns never reserve.
#[derive(Clone,Copy)]struct Bucket{key:(u32,u32),value:usize,used:bool}
pub struct Index{rows:Vec<Bucket>,used_words:Vec<u32>,used_blocks:Vec<u32>,count:usize,maximum:usize}
pub struct Values<'a>{rows:&'a [Bucket],used_words:&'a [u32],used_blocks:&'a [u32],block_idx:usize,block_bits:u32,word_idx:usize,word_bits:u32}
impl<'a> Iterator for Values<'a>{
    type Item=&'a usize;
    #[inline]
    fn next(&mut self)->Option<Self::Item>{
        loop{
            if self.word_bits!=0{
                let bit=self.word_bits.trailing_zeros() as usize;
                self.word_bits&=self.word_bits-1;
                return Some(&self.rows[(self.word_idx<<5)|bit].value);
            }
            if self.block_bits!=0{
                let wb=self.block_bits.trailing_zeros() as usize;
                self.block_bits&=self.block_bits-1;
                self.word_idx=((self.block_idx-1)<<5)|wb;
                self.word_bits=self.used_words[self.word_idx];
                continue;
            }
            while self.block_idx<self.used_blocks.len(){
                let b=self.used_blocks[self.block_idx];
                self.block_idx+=1;
                if b!=0{self.block_bits=b;break;}
            }
            if self.block_bits==0{return None;}
        }
    }
}
impl Index{
    // Keep a low load factor even at the admitted maximum. Empty buckets
    // guarantee that every live lookup terminates without a sentinel key.
    pub fn new(maximum:usize)->Self{
        let len=(maximum.max(1)*4).next_power_of_two();
        let word_count=len.div_ceil(32);
        let block_count=word_count.div_ceil(32);
        Self{
            rows:vec![Bucket{key:(0,0),value:0,used:false};len],
            used_words:vec![0;word_count],
            used_blocks:vec![0;block_count],
            count:0,
            maximum,
        }
    }
    #[inline]
    fn set_bit(&mut self,idx:usize){
        let word=idx>>5;
        self.used_words[word]|=1u32<<(idx&31);
        self.used_blocks[word>>5]|=1u32<<(word&31);
    }
    #[inline]
    fn clear_bit(&mut self,idx:usize){
        let word=idx>>5;
        self.used_words[word]&=!(1u32<<(idx&31));
        if self.used_words[word]==0{self.used_blocks[word>>5]&=!(1u32<<(word&31));}
    }
    // Resource retirement changes occupancy only; the backing table survives
    // map resets and arbitrarily many generations of the same wire id.
    pub fn clear(&mut self){
        if self.count!=0{
            for (block_idx,block) in self.used_blocks.iter_mut().enumerate(){
                let mut b=*block;
                if b==0{continue;}
                *block=0;
                while b!=0{
                    let wb=b.trailing_zeros() as usize;
                    b&=b-1;
                    let word_idx=(block_idx<<5)|wb;
                    let mut w=self.used_words[word_idx];
                    self.used_words[word_idx]=0;
                    while w!=0{
                        let bit=w.trailing_zeros() as usize;
                        w&=w-1;
                        self.rows[(word_idx<<5)|bit].used=false;
                    }
                }
            }
            self.count=0;
        }
    }
    fn bucket(&self,key:(u32,u32))->usize{
        let mask=self.rows.len()-1;let mut at=hash_bucket(key,mask);
        while self.rows[at].used&&self.rows[at].key!=key{at=(at+1)&mask;}at
    }
    pub fn get(&self,key:&(u32,u32))->Option<&usize>{let at=self.bucket(*key);self.rows[at].used.then_some(&self.rows[at].value)}
    pub fn insert(&mut self,key:(u32,u32),value:usize)->bool{
        let at=self.bucket(key);
        if self.rows[at].used{self.rows[at].value=value;return true;}
        if self.count==self.maximum{return false;}
        self.count+=1;
        self.rows[at]=Bucket{key,value,used:true};
        self.set_bit(at);
        true
    }
    pub fn remove(&mut self,key:&(u32,u32))->Option<usize>{
        let at=self.bucket(*key);if !self.rows[at].used{return None;}
        let value=self.rows[at].value;
        self.rows[at].used=false;
        self.clear_bit(at);
        self.count-=1;
        // Removal never leaves a tombstone. Every displaced entry is placed
        // at the first available bucket on its own original probe sequence.
        let mask=self.rows.len()-1;let mut next=(at+1)&mask;
        while self.rows[next].used{
            let row=self.rows[next];
            self.rows[next].used=false;
            self.clear_bit(next);
            let to=self.bucket(row.key);
            self.rows[to]=row;
            self.set_bit(to);
            next=(next+1)&mask;
        }
        Some(value)
    }
    pub fn values(&self)->Values<'_>{
        Values{
            rows:&self.rows,
            used_words:&self.used_words,
            used_blocks:&self.used_blocks,
            block_idx:if self.count==0{self.used_blocks.len()}else{0},
            block_bits:0,
            word_idx:0,
            word_bits:0,
        }
    }
}
#[inline]
fn hash_bucket(key:(u32,u32),mask:usize)->usize{
    let mut hash=(key.0 as u64)<<32|key.1 as u64;
    hash=(hash^(hash>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
    hash^=hash>>27;
    hash as usize&mask
}
#[cfg(test)]mod tests{use super::*;
    #[test]fn repeated_slot_reuse_keeps_sparse_identities_and_the_fixed_reservation(){
        let mut index=Index::new(32);
        let rows_ptr=index.rows.as_ptr();
        let words_ptr=index.used_words.as_ptr();
        let blocks_ptr=index.used_blocks.as_ptr();
        for generation in 1..10000{
            for id in 0..32{assert!(index.insert((id*65537,generation),id as usize));}
            assert!(!index.insert((99,generation),99));
            assert!(index.insert((0,generation),100));
            assert_eq!(index.get(&(0,generation)),Some(&100));
            assert!(index.insert((0,generation),0));
            let expected:Vec<usize>=index.rows.iter().filter_map(|r| r.used.then_some(r.value)).collect();
            let actual:Vec<usize>=index.values().copied().collect();
            assert_eq!(actual,expected);
            for id in 0..32{
                assert_eq!(index.get(&(id*65537,generation)),Some(&(id as usize)));
                assert_eq!(index.remove(&(id*65537,generation)),Some(id as usize));
            }
            assert_eq!(index.values().count(),0);
            assert_eq!(index.rows.as_ptr(),rows_ptr);
            assert_eq!(index.used_words.as_ptr(),words_ptr);
            assert_eq!(index.used_blocks.as_ptr(),blocks_ptr);
        }
    }

    #[test]fn values_matches_bucket_order_across_large_table_removals_and_clear(){
        let mut index=Index::new(4096);
        for i in 0..1500u32{assert!(index.insert((i.wrapping_mul(2654435761),i%7),i as usize));}
        let check=|idx:&Index|{
            let expected:Vec<usize>=idx.rows.iter().filter_map(|r| r.used.then_some(r.value)).collect();
            let actual:Vec<usize>=idx.values().copied().collect();
            assert_eq!(actual,expected);
        };
        check(&index);
        for i in (0..1500u32).step_by(3){assert_eq!(index.remove(&(i.wrapping_mul(2654435761),i%7)),Some(i as usize));}
        check(&index);
        index.clear();
        assert_eq!(index.values().count(),0);
        assert!(index.rows.iter().all(|r| !r.used));
        assert!(index.used_words.iter().all(|&w| w==0));
        assert!(index.used_blocks.iter().all(|&b| b==0));
    }

    struct LegacyIndex {
        rows: Vec<Bucket>,
        count: usize,
        maximum: usize,
    }
    impl LegacyIndex {
        fn new(maximum: usize) -> Self {
            let len = (maximum.max(1) * 4).next_power_of_two();
            Self { rows: vec![Bucket { key: (0, 0), value: 0, used: false }; len], count: 0, maximum }
        }
        fn clear(&mut self) {
            if self.count != 0 {
                for row in &mut self.rows { row.used = false; }
                self.count = 0;
            }
        }
        fn bucket(&self, key: (u32, u32)) -> usize {
            let mask = self.rows.len() - 1;
            let mut at = hash_bucket(key, mask);
            while self.rows[at].used && self.rows[at].key != key { at = (at + 1) & mask; }
            at
        }
        fn get(&self, key: &(u32, u32)) -> Option<&usize> {
            let at = self.bucket(*key);
            self.rows[at].used.then_some(&self.rows[at].value)
        }
        fn insert(&mut self, key: (u32, u32), value: usize) -> bool {
            let at = self.bucket(key);
            if self.rows[at].used { self.rows[at].value = value; return true; }
            if self.count == self.maximum { return false; }
            self.count += 1;
            self.rows[at] = Bucket { key, value, used: true };
            true
        }
        fn remove(&mut self, key: &(u32, u32)) -> Option<usize> {
            let at = self.bucket(*key);
            if !self.rows[at].used { return None; }
            let value = self.rows[at].value;
            self.rows[at].used = false;
            self.count -= 1;
            let mask = self.rows.len() - 1;
            let mut next = (at + 1) & mask;
            while self.rows[next].used {
                let row = self.rows[next];
                self.rows[next].used = false;
                let to = self.bucket(row.key);
                self.rows[to] = row;
                next = (next + 1) & mask;
            }
            Some(value)
        }
        fn values(&self) -> impl Iterator<Item = &usize> {
            self.rows.iter().filter_map(|row| row.used.then_some(&row.value))
        }
    }

    #[test]
    fn matches_legacy_index_on_random_operations_with_zero_allocations() {
        let mut seed = 0x9e37_79b9u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for max in [4usize, 16, 64, 512, 4096] {
            let mut old = LegacyIndex::new(max);
            let mut new = Index::new(max);
            let key_space = (max as u32) * 2 + 3;
            let steps = if max >= 4096 { 4_000 } else { 12_000 };
            for step in 0..steps {
                let r = next();
                let r2 = next();
                let key = (r % key_space, r2 % 3);
                match (r2 >> 8) % 20 {
                    0..=9 => {
                        let value = r as usize;
                        assert_eq!(new.insert(key, value), old.insert(key, value));
                    }
                    10..=15 => {
                        assert_eq!(new.remove(&key), old.remove(&key));
                    }
                    16..=18 => {
                        assert_eq!(new.get(&key), old.get(&key));
                    }
                    _ => {
                        if step % 97 == 0 {
                            new.clear();
                            old.clear();
                        } else {
                            assert_eq!(new.get(&key), old.get(&key));
                        }
                    }
                }
                if step % 31 == 0 || step + 1 == steps {
                    let expected: Vec<usize> = old.values().copied().collect();
                    let actual: Vec<usize> = new.values().copied().collect();
                    assert_eq!(actual, expected, "bucket order mismatch at max={max} step={step}");
                }
            }
        }

        let mut index = Index::new(512);
        let (_, allocations) = bfe_test_alloc::measure_thread(|| {
            let mut sum = 0usize;
            for step in 0..20_000u32 {
                let key = (step.wrapping_mul(2654435761) % 700, step & 3);
                match step % 5 {
                    0 | 1 => { let _ = index.insert(key, step as usize); }
                    2 => { if let Some(v) = index.remove(&key) { sum = sum.wrapping_add(v); } }
                    3 => { if let Some(&v) = index.get(&key) { sum = sum.wrapping_add(v); } }
                    _ => {
                        for &v in index.values() { sum = sum.wrapping_add(v); }
                        if step % 500 == 499 { index.clear(); }
                    }
                }
            }
            sum
        });
        assert_eq!(allocations, 0, "Index operations after construction must not allocate");
    }
}
